//! "Chat access" on a plugin's page: the chats by the sections of the sidebar, each with two buttons that
//! stay pressed, what the plugin may read and where it may write. A press takes away at once, or picks what
//! is given: all of it in one window of the system. The page decides nothing: the backend asks the user
//! before anything is given.

use std::collections::{BTreeMap, BTreeSet};

use leptos::ev;
use leptos::prelude::*;
use mostik_core::*;

use crate::bridge::{
    self, AccessAsk, ChatRight, MAX_GRANT_CHATS, MAX_GRANT_HOURS, MAX_PREFIX, Permission, PluginGive, PluginInfo,
    SectionRef,
};
use crate::folders;
use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::modal::Modal;
use crate::time;

use super::avatar::{Mark, kind_icon};
use super::org::{current_org, in_current_org};
use super::outgoing::settled;
pub(super) use super::plugin_picks::there;
use super::plugin_picks::{Boxes, Cell, Held, Part, Pick, Picks, Press, Sections, Side, Stand};
use super::plugins::act;
use super::sidebar::section_icon;
use super::state::{Ctx, Phase, ctx};

/// The hours a right may be for.
const HOURS: [u8; 3] = [1, 4, MAX_GRANT_HOURS];
/// So few chats are all shown at first.
const FEW: usize = 15;

/// A chat of the list.
#[derive(Clone, PartialEq)]
struct Line {
    id: ChatId,
    title: String,
    mark: Option<Mark>,
}

/// A section of the sidebar as the list shows it.
#[derive(Clone, PartialEq)]
struct Place {
    id: String,
    title: String,
    emoji: Option<String>,
    /// One the user made: a plugin may have rights in it as such.
    section: Option<SectionRef>,
    chats: Vec<Line>,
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
            Some(Line {
                id: id.clone(),
                // A group's title is its members' to set: without bidi controls or stacks of marks that
                // would cover the other lines.
                title: bridge::cleaned(&super::avatar::display_title(s, ch), false, 80),
                mark: Some(Mark::of(ch)),
            })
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

/// [`places`], and what the plugin has beyond them: chats and sections the page does not know, of another
/// organization or gone.
fn all_places(c: Ctx, info: &PluginInfo, held: &Held) -> Vec<Place> {
    let mut out = places(c);
    if c.phase.get() != Phase::Ready {
        return out;
    }
    let known: BTreeSet<SectionRef> = out.iter().filter_map(|p| p.section.clone()).collect();
    let mut more: BTreeMap<SectionRef, Place> = BTreeMap::new();
    for s in info.sections.iter().filter(|s| !known.contains(&s.section)) {
        more.entry(s.section.clone()).or_insert_with(|| Place {
            id: format!("{}/{}", s.section.org, s.section.folder),
            title: bridge::cleaned(&s.title, false, 80),
            emoji: None,
            section: Some(s.section.clone()),
            chats: vec![],
        });
    }
    let shown: BTreeSet<ChatId> = out.iter().flat_map(|p| &p.chats).map(|l| l.id.clone()).collect();
    let titles: BTreeMap<&ChatId, &str> = info.grants.iter().map(|g| (&g.chat_id, g.title.as_str())).collect();
    let rest: Vec<Line> = held
        .chats()
        .filter(|id| !shown.contains(id))
        .map(|id| Line {
            id: id.clone(),
            title: bridge::cleaned(titles.get(id).copied().unwrap_or_default(), false, 80),
            mark: None,
        })
        .collect();
    out.extend(more.into_values());
    if !rest.is_empty() {
        out.push(Place {
            id: "unknown".into(),
            title: tr().access_rest.into(),
            emoji: None,
            section: None,
            chats: rest,
        });
    }
    out
}

/// The chats of the sections the user made, of those Telemost keeps and the page knows.
fn sections(c: Ctx) -> Sections {
    c.snap.with(|s| {
        let of = |f: &ChatFolder| SectionRef {
            org: f.org.clone(),
            folder: f.id.clone(),
        };
        let known = |f: &ChatFolder| f.chats.iter().filter(|id| s.chat(id).is_some()).cloned().collect();
        s.folders.iter().map(|f| (of(f), known(f))).collect()
    })
}

/// The chats the list shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    /// Those the plugin has access to, or that are picked for it.
    Given,
    /// Those an agent's search found something in, without access to them.
    Hinted,
    Public,
    Private,
    Direct,
}

impl Filter {
    const ALL: [Filter; 6] = [
        Filter::All,
        Filter::Hinted,
        Filter::Given,
        Filter::Public,
        Filter::Private,
        Filter::Direct,
    ];

    /// A channel, of which it is not known who may read it, is not a public one.
    fn has(self, kind: Option<&ChatKind>, given: bool, hinted: bool) -> bool {
        match self {
            Filter::All => true,
            Filter::Given => given,
            Filter::Hinted => hinted,
            Filter::Public => matches!(kind, Some(ChatKind::Group { public: true })),
            Filter::Private => matches!(kind, Some(ChatKind::Group { public: false } | ChatKind::Broadcast)),
            Filter::Direct => matches!(kind, Some(ChatKind::Direct { .. } | ChatKind::Notes)),
        }
    }

    fn title(self) -> &'static str {
        match self {
            Filter::All => tr().chats_all,
            Filter::Given => tr().chats_given,
            Filter::Hinted => tr().chats_hinted,
            Filter::Public => tr().chats_public,
            Filter::Private => tr().chats_private,
            Filter::Direct => tr().chats_direct,
        }
    }
}

/// Nothing is picked, and what is picked is for an hour at first, on the page as in an agent's request:
/// forever only when chosen.
fn nothing() -> Picks {
    Picks::lasting(Some(HOURS[0]))
}

/// The value of a choice in a button's list: `read:4`, `ask:forever`.
fn choice(value: &str) -> Option<(ChatRight, Option<u8>)> {
    let (right, term) = value.split_once(':')?;
    let right = match right {
        "read" => ChatRight::Read,
        "ask" => ChatRight::Ask,
        "send" => ChatRight::Send,
        _ => return None,
    };
    match term {
        "forever" => Some((right, None)),
        h => Some((right, Some(h.parse().ok().filter(|h| HOURS.contains(h))?))),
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

/// What a right is, in words.
fn cell_text(cell: &Cell) -> String {
    let term = match cell.until_ms {
        Some(until) => tr().access_until(&time::ahead(until.saturating_mul(1000))),
        None => tr().access_forever_short.to_owned(),
    };
    let text = match cell.right {
        ChatRight::Read => term,
        ChatRight::Ask => tr().access_ask_short(&term),
        ChatRight::Send => tr().access_send_short(&term),
    };
    match cell.by_section {
        true => tr().access_by_section(&text),
        false => text,
    }
}

/// What the buttons of a row are of.
#[derive(Clone, PartialEq)]
enum Of {
    Chat(ChatId),
    Place(String),
}

/// What the parts of the list work with.
#[derive(Clone, Copy)]
struct Access {
    c: Ctx,
    id: StoredValue<String>,
    info: Memo<Option<PluginInfo>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    held: Memo<Held>,
    sections: Memo<Sections>,
    /// All there are, and those shown, with the chats shown in each.
    all: Memo<Vec<Place>>,
    shown: Memo<Vec<Place>>,
    filtered: Signal<bool>,
    picks: RwSignal<Picks>,
    full: RwSignal<bool>,
    open: RwSignal<BTreeSet<String>>,
    /// While the list is filtered all is open but these.
    shut: RwSignal<BTreeSet<String>>,
    query: RwSignal<String>,
    filter: RwSignal<Filter>,
    /// How many matches of an agent's search are in a chat the plugin may not read.
    hints: Memo<BTreeMap<ChatId, u32>>,
    /// The request of an agent the list is for: only what it asks is given, in chats, and nothing is taken
    /// away.
    ask: StoredValue<Option<AccessAsk>>,
}

impl Access {
    fn may(self, side: Side) -> bool {
        let p = match side {
            Side::Read => Permission::ReadChats,
            Side::Write => Permission::SendMessages,
        };
        let asked = self.ask.with_value(|a| {
            a.as_ref().is_none_or(|a| match side {
                Side::Read => a.read,
                Side::Write => a.write,
            })
        });
        asked
            && self
                .info
                .with(|i| i.as_ref().is_some_and(|i| i.permissions.contains(&p)))
    }

    fn asked(self) -> bool {
        self.ask.with_value(Option::is_some)
    }

    fn boxes(self) -> Boxes {
        Boxes {
            sides: Side::BOTH.into_iter().filter(|s| self.may(*s)).collect(),
            take: !self.asked(),
        }
    }

    /// What the buttons of a section are about: the section as such when all of it is shown.
    fn part(self, id: &str) -> Part {
        let whole = !self.filtered.get() && !self.asked();
        let place = self.shown.with(|l| l.iter().find(|p| p.id == id).cloned());
        let Some(place) = place else { return Part::default() };
        // Those shown here: one shown elsewhere (starred) keeps what it has by itself.
        Part {
            own: place.section.filter(|_| whole),
            chats: place.chats.into_iter().map(|l| l.id).collect(),
        }
    }

    fn stand(self, of: &Of, side: Side) -> Stand {
        let part = match of {
            Of::Place(id) => Some(self.part(id)),
            Of::Chat(_) => None,
        };
        self.picks.with(|p| {
            self.held.with(|held| {
                self.sections.with(|sections| match (of, &part) {
                    (Of::Chat(id), _) => p.chat_stand(held, sections, id, side),
                    (_, Some(part)) => p.part_stand(held, sections, part, side),
                    _ => Stand::Off,
                })
            })
        })
    }

    /// Whether the box is checked, `None` for in part.
    fn checked(self, of: &Of) -> Option<bool> {
        let part = match of {
            Of::Place(id) => self.part(id),
            Of::Chat(_) => Part::default(),
        };
        let boxes = self.boxes();
        self.picks.with(|p| {
            self.held.with(|held| {
                self.sections.with(|sections| match of {
                    Of::Chat(id) => Some(p.chat_checked(held, sections, id, &boxes)),
                    Of::Place(_) => p.part_checked(held, sections, &part, &boxes),
                })
            })
        })
    }

    /// A press of a button, or of the box when no side is said.
    fn press(self, of: &Of, side: Option<Side>) {
        // A window is open, or what was pressed before is on its way.
        if self.busy.get_untracked() {
            return;
        }
        let boxes = untrack(|| self.boxes());
        let part = match of {
            Of::Place(id) => untrack(|| self.part(id)),
            Of::Chat(_) => Part::default(),
        };
        let (held, sections) = (self.held.get_untracked(), self.sections.get_untracked());
        let mut picks = self.picks.get_untracked();
        let what = match (of, side) {
            (Of::Chat(id), Some(side)) => picks.press_chat(&held, &sections, id, side),
            (Of::Chat(id), None) => picks.check_chat(&held, &sections, id, &boxes),
            (Of::Place(_), Some(side)) => picks.press_part(&held, &sections, &part, side),
            (Of::Place(_), None) => picks.check_part(&held, &sections, &part, &boxes),
        };
        // Nothing is taken away where an agent asks for more.
        if self.asked() && matches!(what, Press::Take(_)) {
            return;
        }
        self.full.set(what == Press::Full);
        // What is picked next, when nothing is, is picked as at first.
        self.picks.set(match picks.is_empty() {
            true => nothing(),
            false => picks,
        });
        if let Press::Take(take) = what {
            let id = self.id.get_value();
            // All of it goes when nothing is named.
            if take.chats.is_empty() && take.sections.is_empty() {
                return;
            }
            act(
                self.c,
                self.busy,
                self.error,
                async move { bridge::revoke_plugin_chats(&id, take.chats, take.sections, take.writes).await },
                |_| {},
            );
        }
    }

    /// Whether some of what is given there ends, and whether some of it is written without asking.
    fn limits(self, of: &Of, side: Side) -> (bool, bool) {
        let cells = match (self.cell(of, side), of) {
            (Some(cell), _) => vec![cell],
            // Of a section, what its chats have.
            (None, Of::Place(id)) => {
                let chats = self.part(id).chats;
                self.held
                    .with(|h| chats.iter().filter_map(|c| h.chat(c, side).cloned()).collect())
            }
            (None, Of::Chat(_)) => vec![],
        };
        (
            cells.iter().any(|c| c.until_ms.is_some()),
            cells.iter().any(|c| c.right == ChatRight::Send),
        )
    }

    /// What is picked of a row.
    fn pick(self, of: &Of, side: Side) -> Option<Pick> {
        let part = match of {
            Of::Place(id) => Some(self.part(id)),
            Of::Chat(_) => None,
        };
        self.picks.with(|p| {
            self.sections.with(|sections| match (of, &part) {
                (Of::Chat(id), _) => p.chat_pick(sections, id, side),
                (_, Some(part)) => p.part_pick(sections, part, side),
                _ => None,
            })
        })
    }

    /// What is picked of a row is given as `pick`.
    fn set_pick(self, of: &Of, side: Side, pick: Pick) {
        if self.busy.get_untracked() {
            return;
        }
        let part = match of {
            Of::Place(id) => untrack(|| self.part(id)),
            Of::Chat(_) => Part::default(),
        };
        let (held, sections) = (self.held.get_untracked(), self.sections.get_untracked());
        let mut picks = self.picks.get_untracked();
        let what = match of {
            Of::Chat(id) => picks.set_chat_pick(&held, &sections, id, side, pick),
            Of::Place(_) => picks.set_part_pick(&held, &sections, &part, side, pick),
        };
        self.full.set(what == Press::Full);
        self.picks.set(picks);
    }

    fn give(self, gives: Vec<PluginGive>) {
        let id = self.id.get_value();
        let ask = self.ask.with_value(|a| a.as_ref().map(|a| a.number));
        act(
            self.c,
            self.busy,
            self.error,
            async move { bridge::grant_plugin_chats(&id, gives, ask).await },
            |_| {},
        );
    }

    fn revoke_all(self) {
        let id = self.id.get_value();
        act(
            self.c,
            self.busy,
            self.error,
            async move { bridge::revoke_plugin_chats(&id, vec![], vec![], None).await },
            |_| {},
        );
    }

    /// The right of one side that is given there now; of a section the user made, its own.
    fn cell(self, of: &Of, side: Side) -> Option<Cell> {
        match of {
            Of::Chat(id) => self.held.with(|h| h.chat(id, side).cloned()),
            Of::Place(id) => {
                let section = self.part(id).own?;
                self.held.with(|h| h.section(&section, side).cloned())
            }
        }
    }
}

fn icon_of_place(id: &str, emoji: Option<String>) -> AnyView {
    match (emoji, section_icon(id)) {
        (Some(e), _) => view! { <span class="access-icon">{e}</span> }.into_any(),
        (None, Some(icon)) => view! { <span class="access-icon"><Icon icon=icon size=14/></span> }.into_any(),
        (None, None) => ().into_any(),
    }
}

/// The box of a row.
fn check(a: Access, of: Of, label: String) -> impl IntoView {
    let (on, part, pressed, held) = (of.clone(), of.clone(), of.clone(), of);
    let checked = move || a.checked(&on) == Some(true);
    // An agent's request takes nothing away: there the box of what is given already does nothing.
    let given = move || a.asked() && a.boxes().sides.iter().all(|side| a.stand(&held, *side) == Stand::On);
    view! {
        <input type="checkbox" aria-label=label prop:checked=checked.clone() prop:disabled=given
            prop:indeterminate=move || a.checked(&part).is_none()
            on:change=move |e| {
                a.press(&pressed, None);
                // It shows what is: what may not be picked is not checked.
                event_target::<web_sys::HtmlInputElement>(&e).set_checked(untrack(&checked));
            }/>
    }
}

/// The button of one right: filled for what is given, framed for what is picked; with a list of how long and
/// how, for what is given.
fn right_button(a: Access, of: Of, side: Side, name: String) -> impl IntoView {
    let stand = {
        let of = of.clone();
        Memo::new(move |_| a.stand(&of, side))
    };
    let cell = {
        let of = of.clone();
        Memo::new(move |_| a.cell(&of, side))
    };
    let (text, label) = match side {
        Side::Read => (tr().access_reads, tr().access_read_of(&name)),
        Side::Write => (tr().access_writes, tr().access_write_of(&name)),
    };
    let hint = move || match (stand.get(), cell.get()) {
        (Stand::On, Some(cell)) if a.asked() => cell_text(&cell),
        (Stand::On, Some(cell)) => tr().access_on_hint(&cell_text(&cell)),
        (Stand::On, None) => tr().access_on_all_hint.to_owned(),
        (Stand::Picked, _) => tr().access_picked_hint.to_owned(),
        (Stand::Some, _) => tr().access_some_hint.to_owned(),
        (Stand::Off, _) => tr().access_off_hint.to_owned(),
    };
    let pressed = move || match stand.get() {
        Stand::Off => "false",
        Stand::Some => "mixed",
        Stand::Picked | Stand::On => "true",
    };
    let (press_of, give_of) = (of.clone(), of.clone());
    let pick = {
        let of = of.clone();
        Memo::new(move |_| a.pick(&of, side))
    };
    // What is for a while has a clock, given or picked.
    let limits = {
        let of = of.clone();
        Memo::new(move |_| a.limits(&of, side))
    };
    let sign = move || match stand.get() {
        Stand::On if limits.get().0 => Some(I::Clock),
        Stand::On => Some(I::Check),
        Stand::Picked => pick.get().and_then(|p| p.hours).map(|_| I::Clock),
        Stand::Off | Stand::Some => None,
    };
    let full_label = label.clone();
    let none = Memo::new(|_| None);
    let more = move || {
        let of = give_of.clone();
        let label = tr().access_terms_of(&label);
        let list = match (stand.get(), cell.get()) {
            // What comes with the section is as the section has it.
            (Stand::On, Some(cell)) if !a.asked() && !cell.by_section => {
                let on_change = move |e: ev::Event| {
                    let pick = chosen(&e);
                    // It shows what is, and what is chosen once it is given.
                    event_target::<web_sys::HtmlSelectElement>(&e).set_value("now");
                    let Some(Pick { right, hours }) = pick else { return };
                    let mut give = PluginGive {
                        right,
                        hours,
                        ..PluginGive::default()
                    };
                    match &of {
                        Of::Chat(id) => give.chats.push(id.clone()),
                        Of::Place(id) => give.sections.extend(untrack(|| a.part(id)).own),
                    }
                    if !give.chats.is_empty() || !give.sections.is_empty() {
                        a.give(vec![give]);
                    }
                };
                view! {
                    <select aria-label=label.clone() title=label disabled=move || a.busy.get() on:change=on_change>
                        <option value="now" prop:selected=true>{cell_text(&cell)}</option>
                        {choices(a, side, none)}
                    </select>
                }
                .into_any()
            }
            (Stand::Picked, _) => picked_list(a, of, side, pick, label, None).into_any(),
            _ => return None,
        };
        Some(view! { <span class="right-more"><Icon icon=I::ChevronDown size=12/>{list}</span> })
    };
    let unasked = move || match stand.get() {
        Stand::On => limits.get().1,
        Stand::Picked => pick.get().is_some_and(|p| p.right == ChatRight::Send),
        Stand::Off | Stand::Some => false,
    };
    view! {
        <span class="right" class:on=move || stand.get() == Stand::On class:picked=move || stand.get() == Stand::Picked
            class:some=move || stand.get() == Stand::Some
            class:unasked=move || unasked()>
            <button type="button" class="right-press" aria-label=full_label aria-pressed=pressed title=hint
                on:click=move |_| a.press(&press_of, Some(side))>
                {move || sign().map(|icon| view! { <Icon icon=icon size=12/> })}
                {text}
            </button>
            {more}
        </span>
    }
}

/// What is chosen of a list of terms: the first of it is what is, and shows.
fn chosen(e: &ev::Event) -> Option<Pick> {
    let select = event_target::<web_sys::HtmlSelectElement>(e);
    let (right, hours) = choice(&select.value())?;
    Some(Pick { right, hours })
}

/// How long `right` may be for, `now` chosen.
fn terms(right: ChatRight, now: Memo<Option<Pick>>) -> impl IntoView {
    let option = move |hours: Option<u8>, text: String| {
        let is = move || now.with(|p| *p == Some(Pick { right, hours }));
        view! { <option value=value(right, hours) prop:selected=is>{text}</option> }
    };
    view! {
        {HOURS.map(|h| option(Some(h), tr().hours(h))).into_iter().collect_view()}
        {option(None, tr().access_forever.to_owned())}
    }
}

/// How long a right of `side` may be, and how it writes.
fn choices(a: Access, side: Side, now: Memo<Option<Pick>>) -> AnyView {
    match side {
        Side::Read => terms(ChatRight::Read, now).into_any(),
        Side::Write if a.asked() => terms(ChatRight::Ask, now).into_any(),
        Side::Write => view! {
            <optgroup label=tr().access_ask>{terms(ChatRight::Ask, now)}</optgroup>
            <optgroup label=tr().access_send>{terms(ChatRight::Send, now)}</optgroup>
        }
        .into_any(),
    }
}

/// The list of what is picked of a row: it is given as this says, with the rest.
fn picked_list(
    a: Access,
    of: Of,
    side: Side,
    pick: Memo<Option<Pick>>,
    label: String,
    class: Option<&'static str>,
) -> impl IntoView {
    let on_change = move |e: ev::Event| {
        if let Some(pick) = chosen(&e) {
            a.set_pick(&of, side, pick);
        }
        // It shows what is picked: there may be no room for that.
        let now = pick.get_untracked().map(|p| value(p.right, p.hours));
        event_target::<web_sys::HtmlSelectElement>(&e).set_value(&now.unwrap_or_default());
    };
    view! {
        <select class=class aria-label=label.clone() title=label disabled=move || a.busy.get() on:change=on_change>
            {move || pick.get().is_none().then(|| view! { <option value="" prop:selected=true>{tr().access_terms_mixed}</option> })}
            {choices(a, side, pick)}
        </select>
    }
}

/// Where an agent asks for one right the box picks it, and a button would only say it again: beside the box,
/// how long what is picked is for, or what is given already.
fn term(a: Access, of: Of, side: Side, name: &str) -> impl IntoView + use<> {
    let stand = {
        let of = of.clone();
        Memo::new(move |_| a.stand(&of, side))
    };
    let pick = {
        let of = of.clone();
        Memo::new(move |_| a.pick(&of, side))
    };
    let cell = {
        let of = of.clone();
        Memo::new(move |_| a.cell(&of, side))
    };
    let label = tr().access_terms_of(&match side {
        Side::Read => tr().access_read_of(name),
        Side::Write => tr().access_write_of(name),
    });
    let class = Some("pref-select access-term");
    move || match stand.get() {
        Stand::Picked => Some(picked_list(a, of.clone(), side, pick, label.clone(), class).into_any()),
        Stand::On => cell.get().map(|cell| {
            let icon = match cell.until_ms {
                Some(_) => I::Clock,
                None => I::Check,
            };
            view! { <span class="access-given"><Icon icon=icon size=12/>{cell_text(&cell)}</span> }.into_any()
        }),
        Stand::Off | Stand::Some => None,
    }
}

fn rights(a: Access, of: Of, name: &str) -> impl IntoView + use<> {
    let sides: Vec<Side> = Side::BOTH.into_iter().filter(|side| untrack(|| a.may(*side))).collect();
    let inside = match sides[..] {
        [side] if a.asked() => term(a, of, side, name).into_any(),
        _ => sides
            .into_iter()
            .map(|side| right_button(a, of.clone(), side, name.to_owned()))
            .collect_view()
            .into_any(),
    };
    view! { <span class="rights">{inside}</span> }
}

/// That it is written in without asking.
fn note(a: Access, of: Of) -> impl IntoView {
    let unasked = Memo::new(move |_| a.cell(&of, Side::Write).is_some_and(|c| c.right == ChatRight::Send));
    move || {
        unasked
            .get()
            .then(|| view! { <small class="access-note">{tr().access_unasked}</small> })
    }
}

/// How many matches of an agent's search a chat has.
fn hint_note(a: Access, id: ChatId) -> impl IntoView {
    let found = Memo::new(move |_| a.hints.with(|h| h.get(&id).copied()));
    move || {
        found
            .get()
            .map(|n| view! { <small class="access-note">{tr().hint_found(n)}</small> })
    }
}

fn chat_row(a: Access, line: Line) -> impl IntoView {
    let of = Of::Chat(line.id.clone());
    let icon = line.mark.as_ref().map(|m| kind_icon(m, 14));
    view! {
        <div class="access-row">
            <label class="access-name">
                {check(a, of.clone(), line.title.clone())}
                {icon.map(|i| view! { <span class="access-icon">{i}</span> })}
                <span class="access-title">{line.title.clone()}{note(a, of.clone())}{hint_note(a, line.id)}</span>
            </label>
            {rights(a, of, &line.title)}
        </div>
    }
}

/// The chats that came to a section since it was given, for the user to decide about.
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

#[component]
fn PlaceView(a: Access, id: String) -> impl IntoView {
    let place = {
        let id = id.clone();
        Memo::new(move |_| a.shown.with(|l| l.iter().find(|p| p.id == id).cloned()))
    };
    let open = {
        let id = id.clone();
        Memo::new(move |_| match a.filtered.get() {
            true => !a.shut.with(|s| s.contains(&id)),
            false => a.open.with(|s| s.contains(&id)),
        })
    };
    let fold = move |_| {
        let set = match a.filtered.get_untracked() {
            true => a.shut,
            false => a.open,
        };
        set.update(|s| {
            if !s.remove(&id) {
                s.insert(id.clone());
            }
        });
    };
    let count = move || {
        place.with(|p| {
            let chats = p.as_ref().map_or(&[][..], |p| &p.chats);
            let given = a.held.with(|h| chats.iter().filter(|l| h.any(&l.id)).count());
            let section = p.as_ref().and_then(|p| p.section.as_ref());
            let whole = section.is_some_and(|section| {
                a.held
                    .with(|h| Side::BOTH.iter().any(|s| h.section(section, *s).is_some()))
            });
            let count = match given {
                0 => chats.len().to_string(),
                n => tr().access_count(n, chats.len()),
            };
            match whole {
                true => format!("{count} · {}", tr().access_whole),
                false => count,
            }
        })
    };
    let pending = move || {
        // What an agent asks for is what is decided about there.
        if a.asked() {
            return None;
        }
        let section = place.with(|p| p.as_ref().and_then(|p| p.section.clone()))?;
        let now = a.c.now.get();
        let n = a.info.with(|i| {
            let of = i.as_ref()?.sections.iter();
            let of = of.filter(|s| s.section == section && there(s.until_ms, now));
            Some(of.flat_map(|s| &s.pending).collect::<BTreeSet<_>>().len())
        });
        n.filter(|n| *n > 0).map(|n| pending_view(a, section, n))
    };
    // What is pressed keeps the focus: only another name makes it anew.
    let face = Memo::new(move |_| place.with(|p| p.as_ref().map(|p| (p.id.clone(), p.title.clone(), p.emoji.clone()))));
    let head = move || {
        let (id, title, emoji) = face.get()?;
        let of = Of::Place(id.clone());
        Some(view! {
            {check(a, of.clone(), title.clone())}
            <button type="button" class="access-fold" aria-expanded=move || open.get().to_string() on:click=fold.clone()>
                <span class="access-chevron" class:open=move || open.get()><Icon icon=I::ChevronRight size=14/></span>
                {icon_of_place(&id, emoji)}
                <span class="access-words">
                    <span class="access-title">{title.clone()}</span>
                    " "<small>{count}</small>" "
                    {note(a, of.clone())}
                </span>
            </button>
            {rights(a, of, &title)}
        })
    };
    let chats = move || match open.get() {
        true => place.with(|p| p.as_ref().map(|p| p.chats.clone()).unwrap_or_default()),
        false => vec![],
    };
    view! {
        <div class="access-row head">{head}</div>
        {pending}
        <div class="access-chats">
            <For each=chats key=|l| (l.id.clone(), l.title.clone()) children=move |l| chat_row(a, l)/>
        </div>
    }
}

/// What is picked, to give it in one window; and where there is more than one, how long all of it is for and
/// how it is written.
#[component]
fn Bar(a: Access) -> impl IntoView {
    let writes = Memo::new(move |_| a.picks.with(Picks::writes));
    // Of all that is picked; none where it is not the same.
    let hours = Memo::new(move |_| a.picks.with(Picks::hours));
    let write = Memo::new(move |_| a.picks.with(Picks::write));
    let give = move |_| {
        a.full.set(false);
        a.give(a.picks.with_untracked(Picks::gives));
    };
    let cancel = move |_| {
        a.full.set(false);
        a.picks.set(nothing());
    };
    let many = Memo::new(move |_| a.picks.with(Picks::many));
    let mixed =
        |is: bool, text: &'static str| is.then(|| view! { <option value="" prop:selected=true>{text}</option> });
    let picked = move || {
        let (chats, sections) = a.picks.with(Picks::count);
        tr().access_picked(chats, sections)
    };
    view! {
        <div class="access-bar" role="group" aria-label=tr().access_give>
            <span class="access-count" aria-live="polite">{picked}</span>
            <span class="access-bar-actions">
                // A request has its own answer for that.
                {(!a.asked()).then(|| view! { <button class="btn small" on:click=cancel>{tr().cancel}</button> })}
                <button class="btn primary small" disabled=move || a.busy.get() on:click=give>{tr().access_give}</button>
            </span>
            <Show when=move || many.get()>
                <div class="access-choice">
                    <span>{tr().access_all}</span>
                    <select class="pref-select" aria-label=tr().grant_for disabled=move || a.busy.get() on:change=move |e| {
                        let value = event_target_value(&e);
                        let hours = value.parse::<u8>().ok().filter(|h| HOURS.contains(h));
                        if hours.is_some() || value == "forever" {
                            a.picks.update(|p| p.set_hours(hours));
                        }
                    }>
                        {move || mixed(hours.get().is_none(), tr().access_terms_mixed)}
                        <option value="forever" prop:selected=move || hours.get() == Some(None)>{tr().access_forever}</option>
                        {HOURS.into_iter().map(|h| view! {
                            <option value=h.to_string() prop:selected=move || hours.get() == Some(Some(h))>{tr().hours(h)}</option>
                        }).collect_view()}
                    </select>
                    <Show when=move || writes.get() && !a.asked()>
                        <select class="pref-select" aria-label=tr().access_sending disabled=move || a.busy.get() on:change=move |e| match event_target_value(&e).as_str() {
                            "ask" => a.picks.update(|p| p.set_write(ChatRight::Ask)),
                            "send" => a.picks.update(|p| p.set_write(ChatRight::Send)),
                            _ => {}
                        }>
                            {move || mixed(write.get().is_none(), tr().access_sending_mixed)}
                            <option value="ask" prop:selected=move || write.get() == Some(ChatRight::Ask)>{tr().access_ask}</option>
                            <option value="send" prop:selected=move || write.get() == Some(ChatRight::Send)>{tr().access_send}</option>
                        </select>
                    </Show>
                </div>
            </Show>
            {move || a.full.get().then(|| view! { <p class="access-warn">{tr().access_full(MAX_GRANT_CHATS)}</p> })}
            {move || a.error.get().map(|e| view! { <p class="access-warn">{e}</p> })}
        </div>
    }
}

/// What the list works with, for plugin `id`; `ask` when it answers an agent's request, whose words it is
/// searched for at first.
fn access(
    id: String,
    info: Memo<Option<PluginInfo>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    ask: Option<AccessAsk>,
) -> Access {
    let c = ctx();
    let held = Memo::new(move |_| {
        // Every grant is gone once the session ends.
        if c.phase.get() != Phase::Ready {
            return Held::default();
        }
        let now = c.now.get();
        info.with(|p| {
            p.as_ref()
                .map(|p| Held::of(&p.grants, &p.sections, now))
                .unwrap_or_default()
        })
    });
    let sections = Memo::new(move |_| sections(c));
    let all =
        Memo::new(move |_| held.with(|h| info.with(|p| p.as_ref().map(|p| all_places(c, p, h)).unwrap_or_default())));
    let picks = RwSignal::new(nothing());
    let hints = {
        let id = id.clone();
        Memo::new(move |_| {
            c.plugins.with(|s| {
                let of = s.hints.iter().filter(|h| h.plugin_id == id);
                let chats = of.flat_map(|h| &h.chats).filter(|h| !reads(held, &h.chat_id));
                let listed = |id: &ChatId| all.with(|l| l.iter().any(|p| p.chats.iter().any(|l| &l.id == id)));
                chats
                    .filter(|h| listed(&h.chat_id))
                    .map(|h| (h.chat_id.clone(), h.found))
                    .collect::<BTreeMap<_, _>>()
            })
        })
    };
    let first = ask.as_ref().map(|a| a.looking_for.clone()).unwrap_or_default();
    let query = RwSignal::new(first.clone());
    let filter = RwSignal::new(Filter::All);
    let filtered = Signal::derive(move || filter.get() != Filter::All || query.with(|q| !q.trim().is_empty()));
    let shown = Memo::new(move |_| {
        let q = query.with(|q| q.trim().to_lowercase());
        let filter = filter.get();
        let mut list = all.get();
        if !filtered.get() {
            list.retain(|p| !p.chats.is_empty() || p.section.is_some());
            return list;
        }
        // The agent's words are looked for one by one, until the user looks for something else.
        let words = query.with(|q| (!first.is_empty() && *q == first).then(|| words(q)));
        let fits = |title: &str| {
            let title = title.to_lowercase();
            match &words {
                Some(words) => words.iter().any(|w| title.contains(w)),
                None => title.contains(&q),
            }
        };
        // What is picked is there too, whatever the filter of those given.
        let given = |id: &ChatId| {
            filter != Filter::Given || held.with(|h| sections.with(|s| picks.with(|p| p.chosen(h, s, id))))
        };
        // Those hinted at fit the agent's words, whatever they are called.
        let hinted = |id: &ChatId| hints.with(|h| h.contains_key(id));
        for p in &mut list {
            p.chats.retain(|l| {
                filter.has(l.mark.as_ref().map(|m| &m.kind), given(&l.id), hinted(&l.id))
                    && (fits(&l.title) || words.is_some() && hinted(&l.id))
            });
        }
        list.retain(|p| !p.chats.is_empty());
        list
    });
    let a = Access {
        c,
        id: StoredValue::new(id),
        info,
        busy,
        error,
        held,
        sections,
        all,
        shown,
        filtered,
        picks,
        full: RwSignal::new(false),
        open: RwSignal::new(BTreeSet::new()),
        shut: RwSignal::new(BTreeSet::new()),
        query,
        filter,
        hints,
        ask: StoredValue::new(ask),
    };
    // Given, left or ended meanwhile: not picked any more.
    Effect::new(move |_| {
        let (held, sections) = (held.get(), sections.get());
        let known: BTreeSet<ChatId> = a
            .all
            .with(|l| l.iter().flat_map(|p| &p.chats).map(|l| l.id.clone()).collect());
        let left = picks.get_untracked().pruned(&held, &sections, |id| known.contains(id));
        if picks.with_untracked(|p| *p != left) {
            picks.set(match left.is_empty() {
                true => nothing(),
                false => left,
            });
        }
    });
    // Nothing more to show there.
    Effect::new(move |_| {
        if filter.get() == Filter::Hinted && hints.with(BTreeMap::is_empty) && picks.with(Picks::is_empty) {
            filter.set(Filter::All);
        }
    });
    // Those it has something in are open at first, or all where there are few chats.
    let begun = StoredValue::new(false);
    Effect::new(move |_| {
        let list = all.get();
        if begun.get_value() || list.is_empty() {
            return;
        }
        begun.set_value(true);
        let few = list.iter().map(|p| p.chats.len()).sum::<usize>() <= FEW;
        let has = |p: &Place| held.with_untracked(|h| p.chats.iter().any(|l| h.any(&l.id)));
        let open = list.iter().filter(|p| few || has(p)).map(|p| p.id.clone());
        a.open.set(open.collect());
    });
    a
}

/// Whether the plugin may read the chat.
fn reads(held: Memo<Held>, id: &ChatId) -> bool {
    held.with(|h| h.chat(id, Side::Read).is_some())
}

/// The words an agent looks for, as they are looked for in titles: without the ends of the long ones, which
/// differ by their form, and those of one or two letters.
fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| {
            let n = w.chars().count();
            let keep = match n {
                0..=2 => return None,
                3..=4 => n,
                5 => 4,
                _ => n - 2,
            };
            Some(w.chars().take(keep).collect())
        })
        .collect()
}

/// The search, the filters and the list.
#[component]
fn List(a: Access) -> impl IntoView {
    let ids = move || a.shown.with(|l| l.iter().map(|p| p.id.clone()).collect::<Vec<_>>());
    let chip = move |f: Filter| {
        let text = move || match f {
            Filter::Given => a.held.with(|h| match h.chats().count() {
                0 => f.title().to_owned(),
                n => format!("{} · {n}", f.title()),
            }),
            Filter::Hinted => format!("{} · {}", f.title(), a.hints.with(BTreeMap::len)),
            _ => f.title().to_owned(),
        };
        view! {
            <button class="btn small" hidden=move || f == Filter::Hinted && a.hints.with(BTreeMap::is_empty) aria-pressed=move || (a.filter.get() == f).to_string() on:click=move |_| a.filter.set(f)>
                {text}
            </button>
        }
    };
    let nothing = move || {
        a.shown.with(Vec::is_empty).then(|| {
            let query = a.query.with(|q| !q.trim().is_empty());
            let text = match (a.asked(), query) {
                (true, true) => tr().ask_none,
                (false, false) if a.filter.get() == Filter::Given => tr().plugin_no_grants,
                _ => tr().grant_no_chats,
            };
            view! { <p class="pref-hint flush">{text}</p> }
        })
    };
    view! {
        <input class="text-input access-find" placeholder=tr().grant_find_chat aria-label=tr().grant_find_chat
            prop:value=move || a.query.get() on:input=move |e| a.query.set(event_target_value(&e))/>
        <div class="access-kinds" role="group">{Filter::ALL.map(chip).into_iter().collect_view()}</div>
        <div class="access-list">
            <For each=ids key=|id| id.clone() children=move |id| view! { <PlaceView a=a id=id/> }/>
            {nothing}
        </div>
    }
}

/// The chats by the sections of the sidebar, each with what the plugin may do there; and what goes before
/// its messages.
#[component]
pub(super) fn PluginAccess(
    id: String,
    info: Memo<Option<PluginInfo>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let c = ctx();
    let a = access(id.clone(), info, busy, error, None);
    let writes = Memo::new(move |_| a.may(Side::Write));
    let top = NodeRef::<leptos::html::Div>::new();
    // Opened from the hint: at the chats it is about.
    Effect::new(move |_| {
        let Some(el) = top.get() else { return };
        if c.hinted.with(|h| h.as_deref() == Some(id.as_str())) {
            c.hinted.set(None);
            a.filter.set(Filter::Hinted);
            request_animation_frame(move || el.scroll_into_view());
        }
    });
    view! {
        <h3 class="pref-h">{tr().plugin_chat_access}</h3>
        <p class="pref-hint flush">{tr().access_hint}</p>
        <div class="access" class:busy=move || busy.get() node_ref=top>
            <List a=a/>
            {move || (!a.held.with(Held::is_empty)).then(|| view! {
                <div class="pref-actions">
                    <button class="btn small" disabled=move || busy.get() on:click=move |_| a.revoke_all()>{tr().revoke_access}</button>
                </div>
            })}
            <Show when=move || !a.picks.with(Picks::is_empty)>
                <Bar a=a/>
            </Show>
        </div>
        {move || writes.get().then(|| view! { <Prefix a=a/> })}
    }
}

/// The request of an agent that waits first, when one does.
pub(super) fn asked_first(c: Ctx) -> Option<AccessAsk> {
    if c.phase.get() != Phase::Ready {
        return None;
    }
    c.plugins.with(|s| s.asks.first().cloned())
}

/// An agent asks for access: what it looks for and why, in its words, and the list to pick from.
#[component]
pub(super) fn AskDialog(ask: AccessAsk) -> impl IntoView {
    let c = ctx();
    let (busy, error) = (RwSignal::new(false), RwSignal::new(None));
    let id = ask.plugin_id.clone();
    let info = {
        let id = id.clone();
        Memo::new(move |_| c.plugins.with(|s| s.plugins.iter().find(|p| p.id == id).cloned()))
    };
    let number = ask.number;
    let a = access(id, info, busy, error, Some(ask.clone()));
    // A message or an agent to let in shows over it.
    let ready = settled(move || c.plugins.with(|s| !s.outgoing.is_empty() || s.agent_ask.is_some()));
    let refuse = move |_| {
        act(
            c,
            busy,
            error,
            async move { bridge::refuse_access(number).await },
            |_| {},
        )
    };
    let still = move || !ready.get();
    view! {
        <Modal class="outgoing-modal ask-modal" backdrop_class="ring-backdrop" holds=true alert=tr().ask_title>
            <header><h2>{tr().ask_title}</h2></header>
            <p class="outgoing-from">{tr().ask_from(&ask.client, &ask.plugin, ask.write)}</p>
            <p class="muted">{tr().ask_why}</p>
            <blockquote class="quote">{ask.why.clone()}</blockquote>
            <p class="muted">{tr().ask_hint}</p>
            <div class="access ask-access" inert=still>
                <List a=a/>
            </div>
            <div inert=still>
                <Show when=move || !a.picks.with(Picks::is_empty)>
                    <Bar a=a/>
                </Show>
            </div>
            {move || error.get().filter(|_| a.picks.with(Picks::is_empty)).map(|e| view! { <p class="access-warn">{e}</p> })}
            <div class="modal-actions" on:keydown=|e: ev::KeyboardEvent| if e.key() == "Enter" { e.prevent_default() }>
                <button class="btn" disabled=move || still() || busy.get() on:click=refuse>{tr().ask_refuse}</button>
            </div>
        </Modal>
    }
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
    // By the field: the page shows its other errors at its top, out of sight from here.
    let refused = RwSignal::new(None::<String>);
    let save = move || {
        if !changed() {
            return;
        }
        let (id, prefix) = (a.id.get_value(), typed.get_untracked().trim().to_owned());
        act(
            a.c,
            a.busy,
            refused,
            async move { bridge::set_plugin_prefix(&id, &prefix).await },
            |_| {},
        );
    };
    let before = move || typed.with(|t| t.trim().to_owned());
    let sent = move || a.c.plugins.with(|s| tr().sends_made(&s.requests));
    view! {
        <h3 class="pref-h">{tr().prefix_title}</h3>
        <p class="pref-hint flush">{tr().prefix_hint}</p>
        <div class="access-prefix">
            <input class="text-input" aria-label=tr().prefix_label maxlength=MAX_PREFIX.to_string() spellcheck="false"
                prop:value=move || typed.get()
                on:input=move |e| { refused.set(None); typed.set(event_target_value(&e)) }
                on:keydown=move |e: ev::KeyboardEvent| if e.key() == "Enter" { save() }/>
            <button class="btn small" disabled=move || a.busy.get() || !changed() on:click=move |_| save()>{tr().save}</button>
        </div>
        {move || refused.get().map(|e| view! { <p class="pref-error" role="alert">{e}</p> })}
        <div class="access-sample" role="note" aria-label=tr().prefix_as><b>{before}</b>" "<i>{tr().prefix_sample}</i></div>
        {move || typed.with(|t| t.trim().is_empty()).then(|| view! { <p class="pref-hint flush">{tr().prefix_empty}</p> })}
        <p class="pref-hint flush">{sent}</p>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_read_back() {
        for right in [ChatRight::Read, ChatRight::Ask, ChatRight::Send] {
            for hours in [None, Some(1), Some(4), Some(8)] {
                assert_eq!(choice(&value(right, hours)), Some((right, hours)));
            }
        }
        for bad in ["now", "none", "", "read", "read:2", "write:1", "ask:x"] {
            assert_eq!(choice(bad), None, "{bad}");
        }
    }

    #[test]
    fn what_is_picked_is_for_an_hour_at_first() {
        let mut p = nothing();
        p.press_chat(&Held::default(), &Sections::default(), &ChatId("a".into()), Side::Read);
        let terms: Vec<_> = p.gives().iter().map(|g| g.hours).collect();
        assert_eq!(terms, [Some(1)]);
    }

    #[test]
    fn an_agent_s_words_fit_their_other_forms() {
        assert_eq!(words("Платежи, возвраты; PAY-12 по QA"), ["плате", "возвра", "pay"]);
        assert!(words(" -, ").is_empty());
        let title = "команда платежей";
        assert!(words("платежи").iter().all(|w| title.contains(w.as_str())));
    }

    #[test]
    fn the_filters_tell_chats_apart() {
        let public = ChatKind::Group { public: true };
        let private = ChatKind::Group { public: false };
        let has = |f: Filter, kind: Option<&ChatKind>| f.has(kind, false, false);
        assert!(has(Filter::Public, Some(&public)) && !has(Filter::Public, Some(&private)));
        assert!(has(Filter::Private, Some(&private)) && has(Filter::Private, Some(&ChatKind::Broadcast)));
        assert!(has(Filter::Direct, Some(&ChatKind::Notes)) && !Filter::Direct.has(None, true, true));
        assert!(Filter::Given.has(None, true, false) && !has(Filter::Given, Some(&public)));
        assert!(Filter::Hinted.has(None, false, true) && !Filter::Hinted.has(Some(&public), true, false));
        assert!(has(Filter::All, None));
    }
}
