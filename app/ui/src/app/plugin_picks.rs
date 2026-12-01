//! What a plugin may do in the chats and sections of "Chat access", what the user picked to give it, and
//! what a press of a button there does. Nothing here is of the page.

use std::collections::{BTreeMap, BTreeSet};

use mostik_core::ChatId;

use crate::bridge::{ChatGrant, ChatRight, PluginGive, SectionGrant, SectionRef};

/// The most one window gives (the backend's limits).
pub(super) const MAX_CHATS: usize = 50;
pub(super) const MAX_SECTIONS: usize = 20;

/// Whether what was given until then still holds: one past its time is gone (the backend no longer
/// counts it), shown or not.
pub(super) fn there(until_ms: Option<u64>, now: f64) -> bool {
    until_ms.is_none_or(|until| until as f64 > now)
}

/// The two rights there are, each with a button of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Read,
    Write,
}

impl Side {
    pub(super) const BOTH: [Side; 2] = [Side::Read, Side::Write];

    fn of(right: ChatRight) -> Self {
        if right.writes() { Side::Write } else { Side::Read }
    }

    pub(super) fn writes(self) -> bool {
        self == Side::Write
    }
}

/// A right as a row shows it, and whether it comes by the chat's section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Cell {
    pub right: ChatRight,
    pub until_ms: Option<u64>,
    pub by_section: bool,
}

type Cells = [Option<Cell>; 2];

/// What the plugin may do now, and the chats of the sections the user made.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Held {
    chats: BTreeMap<ChatId, Cells>,
    sections: BTreeMap<SectionRef, Cells>,
}

impl Held {
    /// What is read for longest shows, by the chat or by its section: any of them is enough to read. To write
    /// a chat's own right comes before that of its section, and of two sections the one that asks.
    pub(super) fn of(grants: &[ChatGrant], sections: &[SectionGrant], now: f64) -> Self {
        let mut out = Held::default();
        let mut grants: Vec<&ChatGrant> = grants.iter().filter(|g| there(g.until_ms, now)).collect();
        let lasts = |g: &ChatGrant| std::cmp::Reverse(g.until_ms.unwrap_or(u64::MAX));
        grants.sort_by_key(|g| match g.right.writes() {
            false => (lasts(g), g.section.is_some(), false),
            true => (std::cmp::Reverse(0), g.section.is_some(), g.right == ChatRight::Send),
        });
        for g in grants {
            let cell = &mut out.chats.entry(g.chat_id.clone()).or_default()[Side::of(g.right) as usize];
            cell.get_or_insert(Cell {
                right: g.right,
                until_ms: g.until_ms,
                by_section: g.section.is_some(),
            });
        }
        for s in sections.iter().filter(|s| there(s.until_ms, now)) {
            let cell = &mut out.sections.entry(s.section.clone()).or_default()[Side::of(s.right) as usize];
            cell.get_or_insert(Cell {
                right: s.right,
                until_ms: s.until_ms,
                by_section: false,
            });
        }
        out
    }

    pub(super) fn chat(&self, id: &ChatId, side: Side) -> Option<&Cell> {
        self.chats.get(id)?[side as usize].as_ref()
    }

    pub(super) fn section(&self, section: &SectionRef, side: Side) -> Option<&Cell> {
        self.sections.get(section)?[side as usize].as_ref()
    }

    /// Whether it may do anything in the chat.
    pub(super) fn any(&self, id: &ChatId) -> bool {
        Side::BOTH.iter().any(|s| self.chat(id, *s).is_some())
    }

    pub(super) fn chats(&self) -> impl Iterator<Item = &ChatId> {
        self.chats.keys()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.chats.is_empty() && self.sections.is_empty()
    }
}

/// How a button stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stand {
    Off,
    /// Of a section: in some chats of it.
    Some,
    /// Picked, and given once the user agrees.
    Picked,
    On,
}

impl Stand {
    fn pressed(self) -> bool {
        matches!(self, Stand::Picked | Stand::On)
    }
}

/// What a press takes away at once: of reading or of writing alone, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Take {
    pub chats: Vec<ChatId>,
    pub sections: Vec<SectionRef>,
    pub writes: Option<bool>,
}

/// What came of a press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Press {
    /// Only what is picked changed.
    Done,
    /// No more may be picked at once.
    Full,
    Take(Take),
}

/// The chats of the sections the user made.
pub(super) type Sections = BTreeMap<SectionRef, Vec<ChatId>>;

/// What the buttons of a section of the list are about: the section as such, when the user made it and all
/// of it is shown, or the chats shown.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Part {
    pub own: Option<SectionRef>,
    pub chats: Vec<ChatId>,
}

/// What the boxes do: what they may give, the first side first, and whether they take away what is given.
/// Where an agent asks for more they do not, and what it has already is no matter of theirs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Boxes {
    pub sides: Vec<Side>,
    pub take: bool,
}

/// A right picked, and for how many hours; none for no end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Pick {
    pub right: ChatRight,
    pub hours: Option<u8>,
}

type Picked = [Option<Pick>; 2];

/// What is picked to be given.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Picks {
    chats: BTreeMap<ChatId, Picked>,
    sections: BTreeMap<SectionRef, Picked>,
    /// What is picked next is for this long, and written without asking.
    hours: Option<u8>,
    unasked: bool,
}

impl Picks {
    /// Nothing, and what is picked is for `hours` at first.
    pub(super) fn lasting(hours: Option<u8>) -> Self {
        Picks {
            hours,
            ..Picks::default()
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.chats.is_empty() && self.sections.is_empty()
    }

    /// How many chats and sections are picked.
    pub(super) fn count(&self) -> (usize, usize) {
        (self.chats.len(), self.sections.len())
    }

    fn all(&self) -> impl Iterator<Item = &Pick> {
        let of = self.chats.values().chain(self.sections.values());
        of.flat_map(|p| p.iter().flatten())
    }

    /// How long all of it is for, `None` when not the same.
    pub(super) fn hours(&self) -> Option<Option<u8>> {
        let first = self.all().next()?.hours;
        self.all().all(|p| p.hours == first).then_some(first)
    }

    /// All of it, and what is picked next, is for `hours`.
    pub(super) fn set_hours(&mut self, hours: Option<u8>) {
        self.hours = hours;
        let of = self.chats.values_mut().chain(self.sections.values_mut());
        of.flat_map(|p| p.iter_mut().flatten()).for_each(|p| p.hours = hours);
    }

    pub(super) fn writes(&self) -> bool {
        self.all().any(|p| p.right.writes())
    }

    /// Whether there is more than one right picked, each with a list of its own.
    pub(super) fn many(&self) -> bool {
        self.all().nth(1).is_some()
    }

    /// How all of it is written, `None` when not the same.
    pub(super) fn write(&self) -> Option<ChatRight> {
        let mut of = self.all().map(|p| p.right).filter(|r| r.writes());
        let first = of.next()?;
        of.all(|r| r == first).then_some(first)
    }

    /// All that is written, and what is picked next, is written so.
    pub(super) fn set_write(&mut self, right: ChatRight) {
        self.unasked = right == ChatRight::Send;
        let of = self.chats.values_mut().chain(self.sections.values_mut());
        let writes = of.filter_map(|p| p[Side::Write as usize].as_mut());
        writes.for_each(|p| p.right = right);
    }

    /// What a press picks.
    fn fresh(&self, side: Side) -> Pick {
        Pick {
            right: match side {
                Side::Read => ChatRight::Read,
                Side::Write if self.unasked => ChatRight::Send,
                Side::Write => ChatRight::Ask,
            },
            hours: self.hours,
        }
    }

    /// Without what the plugin has by now and what is not there any more.
    pub(super) fn pruned(mut self, held: &Held, sections: &Sections, known: impl Fn(&ChatId) -> bool) -> Self {
        for side in Side::BOTH {
            for (id, picked) in &mut self.chats {
                picked[side as usize].take_if(|_| held.chat(id, side).is_some());
            }
            for (section, picked) in &mut self.sections {
                picked[side as usize].take_if(|_| held.section(section, side).is_some());
            }
        }
        let some = |picked: &Picked| picked.iter().any(Option::is_some);
        self.chats.retain(|id, picked| known(id) && some(picked));
        self.sections
            .retain(|s, picked| sections.contains_key(s) && some(picked));
        self
    }

    /// What is picked, as it is given: a part of each right and time.
    pub(super) fn gives(&self) -> Vec<PluginGive> {
        let mut out: BTreeMap<Pick, PluginGive> = BTreeMap::new();
        for (id, picked) in &self.chats {
            for pick in picked.iter().flatten() {
                out.entry(*pick).or_default().chats.push(id.clone());
            }
        }
        for (section, picked) in &self.sections {
            for pick in picked.iter().flatten() {
                out.entry(*pick).or_default().sections.push(section.clone());
            }
        }
        out.into_iter()
            .map(|(pick, give)| PluginGive {
                right: pick.right,
                hours: pick.hours,
                ..give
            })
            .collect()
    }

    fn set(&mut self, id: &ChatId, side: Side, pick: Option<Pick>) -> bool {
        if pick.is_some() && !self.chats.contains_key(id) && self.chats.len() >= MAX_CHATS {
            return false;
        }
        let picked = self.chats.entry(id.clone()).or_default();
        picked[side as usize] = pick;
        if picked.iter().all(Option::is_none) {
            self.chats.remove(id);
        }
        true
    }

    fn set_section(&mut self, section: &SectionRef, side: Side, pick: Option<Pick>) -> bool {
        if pick.is_some() && !self.sections.contains_key(section) && self.sections.len() >= MAX_SECTIONS {
            return false;
        }
        let picked = self.sections.entry(section.clone()).or_default();
        picked[side as usize] = pick;
        if picked.iter().all(Option::is_none) {
            self.sections.remove(section);
        }
        true
    }

    fn section_pick(&self, section: &SectionRef, side: Side) -> Option<Pick> {
        self.sections.get(section)?[side as usize]
    }

    /// What is picked of a chat, by itself or with its section.
    pub(super) fn chat_pick(&self, sections: &Sections, id: &ChatId, side: Side) -> Option<Pick> {
        let own = self.chats.get(id).and_then(|p| p[side as usize]);
        // Of two sections, as it is once they are given: read for longest, written in as the one that asks.
        own.or_else(|| {
            let by = self.by_sections(sections, id, side);
            let picks = by.iter().filter_map(|s| self.section_pick(s, side));
            picks.min_by_key(|p| (p.right, std::cmp::Reverse(p.hours.unwrap_or(u8::MAX))))
        })
    }

    /// What is picked of a section: of it as such, or of all its chats when it is the same.
    pub(super) fn part_pick(&self, sections: &Sections, part: &Part, side: Side) -> Option<Pick> {
        if let Some(pick) = part.own.as_ref().and_then(|s| self.section_pick(s, side)) {
            return Some(pick);
        }
        let mut picks = part.chats.iter().filter_map(|id| self.chat_pick(sections, id, side));
        let first = picks.next()?;
        picks.all(|p| p == first).then_some(first)
    }

    /// A chat that is picked is given as `pick`. Of a section picked the others stay as they are, by
    /// themselves: the section would give it the chat too.
    pub(super) fn set_chat_pick(
        &mut self,
        held: &Held,
        sections: &Sections,
        id: &ChatId,
        side: Side,
        pick: Pick,
    ) -> Press {
        self.all_or_nothing(|p| {
            p.part_from_sections(held, sections, std::slice::from_ref(id), side) && p.set(id, side, Some(pick))
        })
    }

    /// Does `f`, which says whether there was room; where there was none all stays as it is.
    fn all_or_nothing(&mut self, f: impl FnOnce(&mut Self) -> bool) -> Press {
        let before = self.clone();
        if f(self) {
            return Press::Done;
        }
        *self = before;
        Press::Full
    }

    /// The chats of `part` that are picked.
    fn picked_of(&self, held: &Held, sections: &Sections, part: &Part, side: Side) -> Vec<ChatId> {
        let picked = |id: &&ChatId| self.chat_stand(held, sections, id, side) == Stand::Picked;
        part.chats.iter().filter(picked).cloned().collect()
    }

    /// What is picked of a section is given as `pick`.
    pub(super) fn set_part_pick(
        &mut self,
        held: &Held,
        sections: &Sections,
        part: &Part,
        side: Side,
        pick: Pick,
    ) -> Press {
        if let Some(own) = part.own.as_ref().filter(|s| self.section_pick(s, side).is_some()) {
            self.set_section(own, side, Some(pick));
            return Press::Done;
        }
        let picked = self.picked_of(held, sections, part, side);
        self.all_or_nothing(|p| {
            p.part_from_sections(held, sections, &picked, side) && picked.iter().all(|id| p.set(id, side, Some(pick)))
        })
    }

    /// The sections picked that some of chats `out` are in are picked no more, their other chats by themselves
    /// instead; whether there was room.
    fn part_from_sections(&mut self, held: &Held, sections: &Sections, out: &[ChatId], side: Side) -> bool {
        let by: BTreeSet<SectionRef> = out.iter().flat_map(|id| self.by_sections(sections, id, side)).collect();
        let chats = by.iter().filter_map(|s| sections.get(s)).flatten();
        let others: BTreeSet<&ChatId> = chats.filter(|id| !out.contains(id)).collect();
        // As they are picked now: of two sections that is not the pick of the first.
        let picks = others.into_iter().filter(|id| held.chat(id, side).is_none());
        let picks: Vec<(&ChatId, Option<Pick>)> = picks.map(|id| (id, self.chat_pick(sections, id, side))).collect();
        for section in &by {
            self.set_section(section, side, None);
        }
        let mut room = true;
        for (id, pick) in picks {
            if self.chat_pick(sections, id, side) != pick {
                room &= self.set(id, side, pick);
            }
        }
        room
    }

    /// The sections picked that `id` is in.
    fn by_sections(&self, sections: &Sections, id: &ChatId, side: Side) -> Vec<SectionRef> {
        let picked = self.sections.iter().filter(|(_, p)| p[side as usize].is_some());
        picked
            .filter(|(s, _)| sections.get(s).is_some_and(|chats| chats.contains(id)))
            .map(|(s, _)| s.clone())
            .collect()
    }

    pub(super) fn chat_stand(&self, held: &Held, sections: &Sections, id: &ChatId, side: Side) -> Stand {
        if held.chat(id, side).is_some() {
            Stand::On
        } else if self.chat_pick(sections, id, side).is_some() {
            Stand::Picked
        } else {
            Stand::Off
        }
    }

    pub(super) fn part_stand(&self, held: &Held, sections: &Sections, part: &Part, side: Side) -> Stand {
        if let Some(own) = &part.own {
            if held.section(own, side).is_some() {
                return Stand::On;
            }
            if self.section_pick(own, side).is_some() {
                return Stand::Picked;
            }
        }
        let stands: BTreeSet<_> = part
            .chats
            .iter()
            .map(|id| match self.chat_stand(held, sections, id, side) {
                Stand::On => 2,
                Stand::Picked => 1,
                _ => 0,
            })
            .collect();
        match (stands.first(), stands.last()) {
            (None, _) | (_, Some(0)) => Stand::Off,
            (Some(0), _) => Stand::Some,
            (Some(2), _) => Stand::On,
            _ => Stand::Picked,
        }
    }

    /// A press of a button of a chat.
    pub(super) fn press_chat(&mut self, held: &Held, sections: &Sections, id: &ChatId, side: Side) -> Press {
        match self.chat_stand(held, sections, id, side) {
            Stand::On => Press::Take(Take {
                chats: vec![id.clone()],
                writes: Some(side.writes()),
                ..Take::default()
            }),
            Stand::Picked => {
                // Of a section picked the others stay picked, by themselves.
                self.all_or_nothing(|p| {
                    // First: its place is for one of the others.
                    p.set(id, side, None);
                    p.part_from_sections(held, sections, std::slice::from_ref(id), side)
                })
            }
            Stand::Off | Stand::Some => match self.set(id, side, Some(self.fresh(side))) {
                true => Press::Done,
                false => Press::Full,
            },
        }
    }

    /// A press of a button of a section.
    pub(super) fn press_part(&mut self, held: &Held, sections: &Sections, part: &Part, side: Side) -> Press {
        match self.part_stand(held, sections, part, side) {
            Stand::On => Press::Take(taken(held, part, Some(side))),
            Stand::Picked => self.drop_part(held, sections, part, side),
            Stand::Off | Stand::Some => match &part.own {
                Some(own) => {
                    if !self.set_section(own, side, Some(self.fresh(side))) {
                        return Press::Full;
                    }
                    // Its chats come with it, those shown elsewhere (starred) too: one picked for less by itself
                    // would have as much as the section.
                    let all = sections.get(own).into_iter().flatten().chain(&part.chats);
                    for id in all {
                        self.set(id, side, None);
                    }
                    Press::Done
                }
                None => {
                    let mut room = true;
                    for id in &part.chats {
                        if self.chat_stand(held, sections, id, side) == Stand::Off {
                            room &= self.set(id, side, Some(self.fresh(side)));
                        }
                    }
                    if room { Press::Done } else { Press::Full }
                }
            },
        }
    }

    /// Picks nothing of `part` any more; what comes with a section picked beyond it stays, by itself.
    fn drop_part(&mut self, held: &Held, sections: &Sections, part: &Part, side: Side) -> Press {
        let picked = self.picked_of(held, sections, part, side);
        self.all_or_nothing(|p| {
            if let Some(own) = &part.own {
                p.set_section(own, side, None);
            }
            // First: their places are for the others.
            for id in &picked {
                p.set(id, side, None);
            }
            p.part_from_sections(held, sections, &picked, side)
        })
    }

    /// Whether a chat may be read or written in, or is picked for that.
    pub(super) fn chosen(&self, held: &Held, sections: &Sections, id: &ChatId) -> bool {
        let mut stands = Side::BOTH.iter().map(|s| self.chat_stand(held, sections, id, *s));
        stands.any(Stand::pressed)
    }

    /// Whether a chat's box is checked: it is chosen, or where an agent asks, picked or with nothing left to pick.
    pub(super) fn chat_checked(&self, held: &Held, sections: &Sections, id: &ChatId, boxes: &Boxes) -> bool {
        if boxes.take {
            return self.chosen(held, sections, id);
        }
        let stands = boxes.sides.iter().map(|s| self.chat_stand(held, sections, id, *s));
        let lacks: Vec<Stand> = stands.filter(|s| *s != Stand::On).collect();
        lacks.is_empty() || lacks.contains(&Stand::Picked)
    }

    /// A press of a chat's box: what is picked is picked no more, else all it has goes, or the first that it
    /// has not is picked.
    pub(super) fn check_chat(&mut self, held: &Held, sections: &Sections, id: &ChatId, boxes: &Boxes) -> Press {
        let mut dropped = None;
        for side in Side::BOTH {
            if self.chat_stand(held, sections, id, side) == Stand::Picked {
                let what = self.press_chat(held, sections, id, side);
                dropped = dropped.filter(|d| *d == Press::Full).or(Some(what));
            }
        }
        if let Some(what) = dropped {
            return what;
        }
        if boxes.take && held.any(id) {
            return Press::Take(Take {
                chats: vec![id.clone()],
                ..Take::default()
            });
        }
        match boxes.sides.iter().find(|s| held.chat(id, **s).is_none()) {
            Some(side) => self.press_chat(held, sections, id, *side),
            None => Press::Done,
        }
    }

    /// Whether a section's box is checked, `None` for in part.
    pub(super) fn part_checked(&self, held: &Held, sections: &Sections, part: &Part, boxes: &Boxes) -> Option<bool> {
        if !boxes.take {
            let lacks = |id: &&ChatId| boxes.sides.iter().any(|s| held.chat(id, *s).is_none());
            let open: Vec<&ChatId> = part.chats.iter().filter(lacks).collect();
            let picked = open.iter().filter(|id| self.chat_checked(held, sections, id, boxes));
            return match picked.count() {
                n if n == open.len() => Some(!part.chats.is_empty()),
                0 => Some(false),
                _ => None,
            };
        }
        let stands = Side::BOTH.map(|s| self.part_stand(held, sections, part, s));
        if stands.iter().any(|s| s.pressed()) {
            Some(true)
        } else if stands.contains(&Stand::Some) {
            None
        } else {
            Some(false)
        }
    }

    /// Whether anything of `part` is picked.
    fn picked_in(&self, held: &Held, sections: &Sections, part: &Part, side: Side) -> bool {
        let own = part.own.as_ref().and_then(|s| self.sections.get(s));
        own.is_some_and(|p| p[side as usize].is_some())
            || part
                .chats
                .iter()
                .any(|id| self.chat_stand(held, sections, id, side) == Stand::Picked)
    }

    /// A press of a section's box: what is picked is picked no more, else all it has goes, or the first that
    /// it has not is picked.
    pub(super) fn check_part(&mut self, held: &Held, sections: &Sections, part: &Part, boxes: &Boxes) -> Press {
        if self.part_checked(held, sections, part, boxes) != Some(true) {
            if boxes.take {
                let side = boxes.sides.first().copied().unwrap_or(Side::Read);
                return self.press_part(held, sections, part, side);
            }
            let mut what = Press::Done;
            for id in &part.chats {
                if !self.chat_checked(held, sections, id, boxes)
                    && self.check_chat(held, sections, id, boxes) == Press::Full
                {
                    what = Press::Full;
                }
            }
            return what;
        }
        let mut dropped = None;
        for side in Side::BOTH {
            if self.picked_in(held, sections, part, side) {
                let what = self.drop_part(held, sections, part, side);
                dropped = dropped.filter(|d| *d == Press::Full).or(Some(what));
            }
        }
        if let Some(what) = dropped {
            return what;
        }
        let take = taken(held, part, None);
        if !boxes.take || (take.chats.is_empty() && take.sections.is_empty()) {
            return Press::Done;
        }
        Press::Take(take)
    }
}

/// All the plugin has in `part`, of one side or of both.
fn taken(held: &Held, part: &Part, side: Option<Side>) -> Take {
    let sides = side.map_or(Side::BOTH.to_vec(), |s| vec![s]);
    let sections: Vec<SectionRef> = part
        .own
        .iter()
        .filter(|s| sides.iter().any(|side| held.section(s, *side).is_some()))
        .cloned()
        .collect();
    let chats = part
        .chats
        .iter()
        .filter(|id| sides.iter().any(|side| held.chat(id, *side).is_some()))
        .cloned()
        .collect();
    Take {
        chats,
        sections,
        writes: side.map(Side::writes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> ChatId {
        ChatId(s.into())
    }

    fn section() -> SectionRef {
        SectionRef {
            org: "1".into(),
            folder: "f".into(),
        }
    }

    fn sections() -> Sections {
        [(section(), vec![id("a"), id("b"), id("c")])].into()
    }

    fn own() -> Part {
        Part {
            own: Some(section()),
            chats: vec![id("a"), id("b"), id("c")],
        }
    }

    fn part(chats: &[&str]) -> Part {
        Part {
            own: None,
            chats: chats.iter().map(|c| id(c)).collect(),
        }
    }

    fn boxes() -> Boxes {
        Boxes {
            sides: Side::BOTH.to_vec(),
            take: true,
        }
    }

    fn asked(sides: &[Side]) -> Boxes {
        Boxes {
            sides: sides.to_vec(),
            take: false,
        }
    }

    fn grant(chat: &str, right: ChatRight, by_section: bool) -> ChatGrant {
        ChatGrant {
            chat_id: id(chat),
            title: chat.into(),
            until_ms: None,
            right,
            section: by_section.then(section),
        }
    }

    fn section_grant(right: ChatRight) -> SectionGrant {
        SectionGrant {
            section: section(),
            title: "S".into(),
            right,
            until_ms: None,
            pending: vec![],
        }
    }

    #[test]
    fn a_chat_s_own_right_shows_before_its_section_s() {
        let held = Held::of(
            &[
                grant("a", ChatRight::Send, true),
                grant("a", ChatRight::Ask, true),
                grant("a", ChatRight::Read, true),
            ],
            &[],
            0.0,
        );
        assert!(held.chat(&id("a"), Side::Read).is_some_and(|c| c.by_section));
        assert_eq!(held.chat(&id("a"), Side::Write).map(|c| c.right), Some(ChatRight::Ask));
        let held = Held::of(
            &[grant("a", ChatRight::Ask, true), grant("a", ChatRight::Send, false)],
            &[],
            0.0,
        );
        assert!(held.chat(&id("a"), Side::Read).is_none());
        let cell = held.chat(&id("a"), Side::Write);
        assert!(cell.is_some_and(|c| c.right == ChatRight::Send && !c.by_section));
        // What is read for longest shows, by the section too.
        let an_hour = ChatGrant {
            until_ms: Some(9),
            ..grant("a", ChatRight::Read, false)
        };
        let held = Held::of(&[an_hour.clone(), grant("a", ChatRight::Read, true)], &[], 0.0);
        let cell = held.chat(&id("a"), Side::Read);
        assert!(cell.is_some_and(|c| c.by_section && c.until_ms.is_none()));
        // What is past its time is not there.
        let late = ChatGrant {
            until_ms: Some(5),
            ..grant("a", ChatRight::Read, false)
        };
        assert!(Held::of(std::slice::from_ref(&late), &[], 4.0).any(&id("a")));
        assert!(Held::of(&[late], &[], 5.0).is_empty());
    }

    #[test]
    fn a_button_picks_and_unpicks_and_takes_away_at_once() {
        let (held, secs) = (Held::of(&[grant("b", ChatRight::Read, false)], &[], 0.0), sections());
        let mut p = Picks::default();
        assert_eq!(p.press_chat(&held, &secs, &id("a"), Side::Write), Press::Done);
        assert_eq!(p.chat_stand(&held, &secs, &id("a"), Side::Write), Stand::Picked);
        assert_eq!(p.chat_stand(&held, &secs, &id("a"), Side::Read), Stand::Off);
        assert!(p.writes() && p.count() == (1, 0));
        assert_eq!(p.press_chat(&held, &secs, &id("a"), Side::Write), Press::Done);
        assert!(p.is_empty());
        // What it has goes, and nothing is picked.
        let take = Take {
            chats: vec![id("b")],
            sections: vec![],
            writes: Some(false),
        };
        assert_eq!(p.press_chat(&held, &secs, &id("b"), Side::Read), Press::Take(take));
        assert!(p.is_empty());
    }

    #[test]
    fn what_is_picked_is_given_by_its_rights() {
        let (held, secs) = (Held::default(), sections());
        let mut p = Picks::default();
        p.press_chat(&held, &secs, &id("x"), Side::Read);
        p.press_chat(&held, &secs, &id("y"), Side::Read);
        p.press_chat(&held, &secs, &id("y"), Side::Write);
        p.press_part(&held, &secs, &own(), Side::Write);
        let give = |chats: &[&str], sections: Vec<SectionRef>, right: ChatRight, hours: Option<u8>| PluginGive {
            chats: chats.iter().map(|c| id(c)).collect(),
            sections,
            right,
            hours,
        };
        assert_eq!(
            p.gives(),
            [
                give(&["x", "y"], vec![], ChatRight::Read, None),
                give(&["y"], vec![section()], ChatRight::Ask, None),
            ]
        );
        // Each for its own time, and written as it is said.
        let an_hour = |right| Pick { right, hours: Some(1) };
        p.set_chat_pick(&held, &secs, &id("y"), Side::Read, an_hour(ChatRight::Read));
        p.set_part_pick(&held, &secs, &own(), Side::Write, an_hour(ChatRight::Send));
        assert_eq!((p.hours(), p.write()), (None, None));
        assert!(p.many());
        let timed = [
            give(&["x"], vec![], ChatRight::Read, None),
            give(&["y"], vec![], ChatRight::Read, Some(1)),
            give(&["y"], vec![], ChatRight::Ask, None),
            give(&[], vec![section()], ChatRight::Send, Some(1)),
        ];
        assert_eq!(p.gives(), timed);
        // What was given is not picked any more; what was not is.
        let held = Held::of(
            &[grant("x", ChatRight::Read, false), grant("y", ChatRight::Read, false)],
            &[],
            0.0,
        );
        assert_eq!(p.clone().pruned(&held, &secs, |_| true).gives(), timed[2..]);
        assert!(p.clone().pruned(&held, &Sections::new(), |_| false).is_empty());
        // Or all alike.
        p.set_hours(Some(4));
        p.set_write(ChatRight::Ask);
        assert_eq!((p.hours(), p.write()), (Some(Some(4)), Some(ChatRight::Ask)));
        p.press_chat(&held, &secs, &id("z"), Side::Write);
        let picked = p.chat_pick(&secs, &id("z"), Side::Write);
        let like_them = Pick {
            right: ChatRight::Ask,
            hours: Some(4),
        };
        assert_eq!(picked, Some(like_them));
    }

    #[test]
    fn a_chat_of_a_section_picked_may_have_a_time_of_its_own() {
        let (held, secs) = (Held::default(), sections());
        let mut p = Picks::lasting(Some(8));
        p.press_part(&held, &secs, &own(), Side::Read);
        let of = |p: &Picks, c: &str| p.chat_pick(&secs, &id(c), Side::Read).map(|p| p.hours);
        assert_eq!(of(&p, "b"), Some(Some(8)));
        let an_hour = Pick {
            right: ChatRight::Read,
            hours: Some(1),
        };
        assert_eq!(
            p.set_chat_pick(&held, &secs, &id("b"), Side::Read, an_hour),
            Press::Done
        );
        // The section would give it longer: the others are by themselves now, as long as before.
        assert_eq!(p.count(), (3, 0));
        assert_eq!((of(&p, "a"), of(&p, "b")), (Some(Some(8)), Some(Some(1))));
        assert_eq!(p.part_stand(&held, &secs, &own(), Side::Read), Stand::Picked);
        assert_eq!(p.part_pick(&secs, &own(), Side::Read), None);
        // Of the section at once.
        let forever = Pick {
            right: ChatRight::Read,
            hours: None,
        };
        p.set_part_pick(&held, &secs, &own(), Side::Read, forever);
        assert_eq!(p.part_pick(&secs, &own(), Side::Read), Some(forever));
        assert_eq!(p.hours(), Some(None));
    }

    #[test]
    fn a_section_the_user_made_is_picked_as_such() {
        let (held, secs) = (Held::default(), sections());
        let mut p = Picks::default();
        p.press_chat(&held, &secs, &id("a"), Side::Read);
        assert_eq!(p.part_stand(&held, &secs, &own(), Side::Read), Stand::Some);
        assert_eq!(p.part_checked(&held, &secs, &own(), &boxes()), None);
        assert_eq!(p.press_part(&held, &secs, &own(), Side::Read), Press::Done);
        // Its chats come with it, not by themselves.
        assert_eq!(p.count(), (0, 1));
        assert_eq!(p.chat_stand(&held, &secs, &id("b"), Side::Read), Stand::Picked);
        assert_eq!(p.part_checked(&held, &secs, &own(), &boxes()), Some(true));
        // Without one of them it is the others, each by itself.
        assert_eq!(p.press_chat(&held, &secs, &id("b"), Side::Read), Press::Done);
        assert_eq!(p.count(), (2, 0));
        assert_eq!(p.chat_stand(&held, &secs, &id("b"), Side::Read), Stand::Off);
        assert_eq!(p.chat_stand(&held, &secs, &id("c"), Side::Read), Stand::Picked);
        assert_eq!(p.part_stand(&held, &secs, &own(), Side::Read), Stand::Some);
    }

    #[test]
    fn a_starred_chat_of_a_section_picked_has_no_time_of_its_own() {
        let (held, secs) = (Held::default(), sections());
        let mut p = Picks::lasting(Some(1));
        p.press_chat(&held, &secs, &id("a"), Side::Read);
        p.set_hours(None);
        p.press_chat(&held, &secs, &id("a"), Side::Write);
        // It is shown elsewhere: the section has the others.
        let shown = Part {
            chats: vec![id("b"), id("c")],
            ..own()
        };
        p.press_part(&held, &secs, &shown, Side::Read);
        assert_eq!(p.count(), (1, 1));
        let picked = p.chat_pick(&secs, &id("a"), Side::Read).map(|p| p.hours);
        assert_eq!(picked, Some(None));
        assert!(p.gives().iter().all(|g| g.right.writes() || g.chats.is_empty()));
    }

    #[test]
    fn of_two_sections_picked_a_chat_has_what_it_would_be_given() {
        let other = SectionRef {
            folder: "g".into(),
            ..section()
        };
        let chats = vec![id("a"), id("b")];
        let secs: Sections = [(section(), chats.clone()), (other.clone(), chats.clone())].into();
        let part = |own: SectionRef| Part {
            own: Some(own),
            chats: chats.clone(),
        };
        let held = Held::default();
        let mut p = Picks::lasting(Some(1));
        p.press_part(&held, &secs, &part(section()), Side::Read);
        p.press_part(&held, &secs, &part(section()), Side::Write);
        p.set_part_pick(
            &held,
            &secs,
            &part(section()),
            Side::Write,
            Pick {
                right: ChatRight::Send,
                hours: None,
            },
        );
        for side in Side::BOTH {
            let pick = Pick {
                hours: None,
                ..p.fresh(side)
            };
            p.set_section(&other, side, Some(pick));
        }
        let of = |side| p.chat_pick(&secs, &id("a"), side).map(|p| (p.right, p.hours));
        assert_eq!(of(Side::Read), Some((ChatRight::Read, None)));
        assert_eq!(of(Side::Write), Some((ChatRight::Ask, None)));
        // Nor does one get more because another of theirs is let go or has its term changed.
        for side in Side::BOTH {
            let is = p.chat_pick(&secs, &id("b"), side);
            let mut gone = p.clone();
            assert_eq!(gone.press_chat(&held, &secs, &id("a"), side), Press::Done);
            assert_eq!(gone.chat_pick(&secs, &id("b"), side), is);
            let mut changed = p.clone();
            let pick = changed.fresh(side);
            assert_eq!(changed.set_chat_pick(&held, &secs, &id("a"), side, pick), Press::Done);
            assert_eq!(changed.chat_pick(&secs, &id("b"), side), is);
        }
    }

    #[test]
    fn what_has_no_room_leaves_all_as_it_is() {
        let many: Vec<ChatId> = (0..MAX_CHATS + 10).map(|i| id(&format!("{i:03}"))).collect();
        let secs: Sections = [(section(), many.clone())].into();
        let all = Part {
            own: Some(section()),
            chats: many.clone(),
        };
        let held = Held::default();
        let mut p = Picks::default();
        p.press_part(&held, &secs, &all, Side::Read);
        let before = p.clone();
        let an_hour = Pick {
            right: ChatRight::Read,
            hours: Some(1),
        };
        assert_eq!(
            p.set_chat_pick(&held, &secs, &many[59], Side::Read, an_hour),
            Press::Full
        );
        assert_eq!(p, before);
        assert_eq!(p.press_chat(&held, &secs, &many[59], Side::Read), Press::Full);
        assert_eq!(p, before);
        // All of them at once, as the list is filtered: the section goes.
        let shown = Part {
            chats: many.clone(),
            ..Part::default()
        };
        assert_eq!(p.clone().press_part(&held, &secs, &shown, Side::Read), Press::Done);
        // Of one more than there is room for, one may be let go.
        let secs: Sections = [(section(), many[..=MAX_CHATS].to_vec())].into();
        assert_eq!(p.press_chat(&held, &secs, &many[0], Side::Read), Press::Done);
        assert_eq!(p.count(), (MAX_CHATS, 0));
        // What goes out leaves its place: one by itself and one of a section of one more than there is room for.
        let alone = ChatId("alone".into());
        let mut p = Picks::default();
        p.press_chat(&held, &secs, &alone, Side::Read);
        assert!(p.set_section(&section(), Side::Read, Some(p.fresh(Side::Read))));
        let starred = Part {
            chats: vec![alone, many[0].clone()],
            ..Part::default()
        };
        assert_eq!(p.press_part(&held, &secs, &starred, Side::Read), Press::Done);
        assert_eq!(p.count(), (MAX_CHATS, 0));
        // No more sections than there may be: what is picked of its chats stays.
        let section_of = |i: usize| SectionRef {
            folder: i.to_string(),
            ..section()
        };
        let secs: Sections = (0..=MAX_SECTIONS)
            .map(|i| (section_of(i), vec![many[i].clone()]))
            .collect();
        let part_of = |i: usize, chats: Vec<ChatId>| Part {
            own: Some(section_of(i)),
            chats,
        };
        let mut p = Picks::default();
        for (i, id) in many.iter().enumerate().take(MAX_SECTIONS) {
            p.press_part(&held, &secs, &part_of(i, vec![id.clone()]), Side::Read);
        }
        p.press_chat(&held, &secs, &many[MAX_SECTIONS], Side::Read);
        let before = p.clone();
        assert_eq!(
            p.press_part(&held, &secs, &part_of(MAX_SECTIONS, vec![]), Side::Read),
            Press::Full
        );
        assert_eq!(p, before);
    }

    #[test]
    fn a_section_s_rights_go_with_those_of_its_chats() {
        let grants = [
            grant("a", ChatRight::Read, true),
            grant("b", ChatRight::Read, true),
            grant("b", ChatRight::Ask, false),
        ];
        let held = Held::of(&grants, &[section_grant(ChatRight::Read)], 0.0);
        let secs = sections();
        let mut p = Picks::default();
        assert_eq!(p.part_stand(&held, &secs, &own(), Side::Read), Stand::On);
        assert_eq!(p.part_stand(&held, &secs, &own(), Side::Write), Stand::Some);
        let take = |chats: &[&str], writes| {
            Press::Take(Take {
                chats: chats.iter().map(|c| id(c)).collect(),
                sections: vec![section()],
                writes,
            })
        };
        assert_eq!(
            p.press_part(&held, &secs, &own(), Side::Read),
            take(&["a", "b"], Some(false))
        );
        assert_eq!(p.check_part(&held, &secs, &own(), &boxes()), take(&["a", "b"], None));
        // Of some of its chats shown it is those alone.
        let some = part(&["a", "c"]);
        assert_eq!(p.part_stand(&held, &secs, &some, Side::Read), Stand::Some);
        p.press_part(&held, &secs, &some, Side::Read);
        assert_eq!(p.count(), (1, 0));
        assert_eq!(p.chat_stand(&held, &secs, &id("c"), Side::Read), Stand::Picked);
        assert_eq!(p.part_stand(&held, &secs, &some, Side::Read), Stand::Picked);
    }

    #[test]
    fn a_section_stands_as_its_chats_once_all_of_them_do() {
        let secs = sections();
        let all = [grant("a", ChatRight::Read, false), grant("b", ChatRight::Read, false)];
        let held = Held::of(&all, &[], 0.0);
        let mut p = Picks::default();
        assert_eq!(p.part_stand(&held, &secs, &own(), Side::Read), Stand::Some);
        // Those it has, with the last one picked.
        p.press_chat(&held, &secs, &id("c"), Side::Read);
        assert_eq!(p.part_stand(&held, &secs, &own(), Side::Read), Stand::Picked);
        assert_eq!(p.press_part(&held, &secs, &own(), Side::Read), Press::Done);
        assert!(p.is_empty());
        // All of them, each by itself: they go as they came.
        let every = [&all[..], &[grant("c", ChatRight::Read, false)]].concat();
        let held = Held::of(&every, &[], 0.0);
        assert_eq!(p.part_stand(&held, &secs, &own(), Side::Read), Stand::On);
        let take = Take {
            chats: vec![id("a"), id("b"), id("c")],
            sections: vec![],
            writes: Some(false),
        };
        assert_eq!(p.press_part(&held, &secs, &own(), Side::Read), Press::Take(take));
    }

    #[test]
    fn of_a_section_picked_a_part_is_dropped_by_itself() {
        let (held, secs) = (Held::default(), sections());
        let mut p = Picks::default();
        p.press_part(&held, &secs, &own(), Side::Read);
        // The list is filtered: only one of its chats shows.
        let shown = part(&["a"]);
        assert_eq!(p.part_stand(&held, &secs, &shown, Side::Read), Stand::Picked);
        assert_eq!(p.press_part(&held, &secs, &shown, Side::Read), Press::Done);
        assert_eq!(p.part_stand(&held, &secs, &shown, Side::Read), Stand::Off);
        assert_eq!(p.count(), (2, 0));
        p.press_part(&held, &secs, &own(), Side::Read);
        assert_eq!(p.check_part(&held, &secs, &shown, &boxes()), Press::Done);
        assert_eq!(p.chat_stand(&held, &secs, &id("a"), Side::Read), Stand::Off);
        assert_eq!(p.chat_stand(&held, &secs, &id("b"), Side::Read), Stand::Picked);
    }

    #[test]
    fn a_box_gives_what_is_first_and_takes_all() {
        let (held, secs) = (Held::of(&[grant("b", ChatRight::Ask, false)], &[], 0.0), sections());
        let mut p = Picks::default();
        assert_eq!(p.check_chat(&held, &secs, &id("a"), &boxes()), Press::Done);
        p.press_chat(&held, &secs, &id("a"), Side::Write);
        assert_eq!(p.check_chat(&held, &secs, &id("a"), &boxes()), Press::Done);
        assert!(p.is_empty());
        // What is picked is dropped first: what it has goes with a press of its own.
        p.press_chat(&held, &secs, &id("b"), Side::Read);
        assert_eq!(p.check_chat(&held, &secs, &id("b"), &boxes()), Press::Done);
        assert!(p.is_empty());
        let all = Press::Take(Take {
            chats: vec![id("b")],
            ..Take::default()
        });
        assert_eq!(p.check_chat(&held, &secs, &id("b"), &boxes()), all);
        assert!(p.is_empty());
        let list = part(&["x", "y"]);
        assert_eq!(p.check_part(&held, &secs, &list, &boxes()), Press::Done);
        assert_eq!(p.count(), (2, 0));
        assert_eq!(p.check_part(&held, &secs, &list, &boxes()), Press::Done);
        assert!(p.is_empty());
    }

    #[test]
    fn a_section_s_box_pressed_twice_takes_nothing_away() {
        let held = Held::of(&[grant("a", ChatRight::Read, false)], &[], 0.0);
        let secs = sections();
        for part in [own(), part(&["a", "b", "c"])] {
            let mut p = Picks::default();
            assert_eq!(p.part_checked(&held, &secs, &part, &boxes()), None);
            assert_eq!(p.check_part(&held, &secs, &part, &boxes()), Press::Done);
            assert_eq!(p.part_checked(&held, &secs, &part, &boxes()), Some(true));
            assert_eq!(p.check_part(&held, &secs, &part, &boxes()), Press::Done);
            assert!(p.is_empty());
        }
    }

    #[test]
    fn where_an_agent_asks_the_boxes_are_of_what_it_lacks() {
        let held = Held::of(
            &[grant("a", ChatRight::Read, false), grant("b", ChatRight::Ask, false)],
            &[],
            0.0,
        );
        let (secs, writes) = (sections(), asked(&[Side::Write]));
        let mut p = Picks::default();
        // What it reads already is not picked to write in; where it writes there is nothing to pick.
        assert!(!p.chat_checked(&held, &secs, &id("a"), &writes) && p.chat_checked(&held, &secs, &id("b"), &writes));
        assert_eq!(p.check_chat(&held, &secs, &id("b"), &writes), Press::Done);
        assert!(p.is_empty());
        assert_eq!(p.check_chat(&held, &secs, &id("a"), &writes), Press::Done);
        assert_eq!(p.chat_stand(&held, &secs, &id("a"), Side::Write), Stand::Picked);
        assert!(p.chat_checked(&held, &secs, &id("a"), &writes));
        let list = part(&["a", "b", "c"]);
        assert_eq!(p.part_checked(&held, &secs, &list, &writes), None);
        assert_eq!(p.check_part(&held, &secs, &list, &writes), Press::Done);
        assert_eq!(
            (p.count(), p.part_checked(&held, &secs, &list, &writes)),
            ((2, 0), Some(true))
        );
        assert_eq!(p.check_part(&held, &secs, &list, &writes), Press::Done);
        assert!(p.is_empty());
        // Both asked: what it reads is picked to write in.
        let both = asked(&Side::BOTH);
        assert_eq!(p.check_part(&held, &secs, &list, &both), Press::Done);
        assert_eq!(p.chat_stand(&held, &secs, &id("a"), Side::Write), Stand::Picked);
        assert_eq!(p.chat_stand(&held, &secs, &id("b"), Side::Read), Stand::Picked);
        assert_eq!(p.chat_stand(&held, &secs, &id("c"), Side::Write), Stand::Off);
        assert_eq!(p.part_checked(&held, &secs, &part(&[]), &both), Some(false));
    }

    #[test]
    fn no_more_is_picked_than_one_window_gives() {
        let (held, secs) = (Held::default(), Sections::new());
        let many: Vec<String> = (0..MAX_CHATS + 5).map(|i| format!("{i:03}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let mut p = Picks::default();
        assert_eq!(p.press_part(&held, &secs, &part(&many), Side::Read), Press::Full);
        assert_eq!(p.count(), (MAX_CHATS, 0));
        // Another right of one picked takes no room.
        assert_eq!(p.press_chat(&held, &secs, &id("000"), Side::Write), Press::Done);
        assert_eq!(p.press_chat(&held, &secs, &id("054"), Side::Write), Press::Full);
    }
}
