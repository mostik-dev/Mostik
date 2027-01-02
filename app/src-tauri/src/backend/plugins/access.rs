//! What a plugin may do in which chats: rights the user gives, each for some hours or forever, to a
//! chat or to a section of the sidebar (a Telemost folder the user made).
//!
//! A right in a section is in the chats of it the user agreed to. Sections are kept by Telemost, and
//! what is in one may change from anywhere the user is signed in, and by the page, so a chat that came
//! to a section has the right only once the user says so in a window: at once when they moved it in this
//! Mostik, else when they ask on the plugin's page. One that left the section has it no more, also when
//! it comes back.
//!
//! A plugin from which nothing it reads can leave Mostik ([`may_read_all`]) reads all the user's chats
//! ([`SectionRef::all_chats`]) while it is on: the window that installed or turned it on said so, and there is
//! nothing to pick. They are a section of their own, kept nowhere: they come with its permissions, the chats the
//! user joins later too.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use mostik_core::{ChatFolder, ChatId};
use mostik_ipc::cmd::{self, Args, Out, PluginGive, PluginGrantArgs, PluginRevokeArgs, PluginSectionArgs};
use mostik_ipc::plugins::{
    AgentWrites, ChatGrant, ChatRight, MAX_SECTIONS, PluginsState, SectionGrant, SectionRef, may_read_all,
};
use mostik_plugin_api::{Manifest, Permission};
use mostik_yandex::clock;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use super::{
    GRANT_BUDGET_FOR, Inner, MAX_GRANT_CHATS, MAX_GRANT_HOURS, MAX_GRANTS, Record, account_known, audit, audit_in,
    changed, chats_listed, confirm, ensure_loaded, grant_title, lang, lock, one_at_a_time, owner_of, records_with,
    refuse_in_safe_mode, restore_grants, save_ended, save_records, seen_as, short, snapshot, t, unquoted,
};
use crate::backend::{AppState, Live, Shared, live};

/// How many chats of one window have a line each in the log; more have one together, or they would
/// push the plugin's other lines out.
const GRANT_LOGGED: usize = 5;
/// The most chats one window may name, those of sections included.
const MAX_WINDOW: usize = 100;
/// How many parts of it: rights, each for its time.
const MAX_GIVES: usize = 15;

/// A right in a chat the plugin has forever: until the user revokes it, leaves the chat, signs out,
/// removes the plugin or turns all plugins off, or an update comes that is not its publisher's. Only
/// while the plugin is on and the account is the one that gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Granted {
    pub chat: String,
    /// Whose it is (see [`owner_of`]).
    pub owner: String,
    /// Not written for reading: records of before there was writing verify as they are.
    #[serde(default, skip_serializing_if = "ChatRight::is_read")]
    pub right: ChatRight,
}

/// A right in a section the plugin has forever, as [`Granted`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GrantedSection {
    pub section: SectionRef,
    /// Its name when it was given.
    #[serde(default)]
    pub title: String,
    pub owner: String,
    pub right: ChatRight,
    /// Its chats the user agreed to, and those they left out.
    pub chats: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub off: BTreeSet<String>,
}

/// A right in a chat.
#[derive(Debug, Clone)]
pub(super) struct Grant {
    pub chat: String,
    /// Its ID for the plugin.
    pub seen_as: String,
    pub title: String,
    pub right: ChatRight,
    /// The [`Section`] it is by; none for one given to the chat itself.
    pub section: Option<u64>,
    /// Until when, by both clocks; none for one forever (see [`Granted`]).
    pub until: Option<(Instant, u64)>,
    /// The session it was given in: a sign-out or an expired session ends it.
    pub generation: u64,
    /// The approval of the plugin it was given to: a new one ends it.
    pub install: u64,
    /// Messages read so far, of a grant without an end since `since`: each once, however often it is
    /// read again. Those being read now are in it too, as many as were asked for.
    pub read: u32,
    /// Those of them the plugin got, by thread and time: a reply in a thread has its own times.
    pub given: BTreeSet<Seen>,
    pub since: Instant,
    /// Its own number: a read counts against, and a page goes out under, the grant it began
    /// under only, not one given to the same chat again since.
    pub number: u64,
}

/// A message the plugin got: the time of the message its thread is under, if it is a reply, and its own.
pub(super) type Seen = (Option<u64>, u64);

/// A right in a section.
#[derive(Debug, Clone)]
pub(super) struct Section {
    pub section: SectionRef,
    pub title: String,
    pub right: ChatRight,
    pub until: Option<(Instant, u64)>,
    pub generation: u64,
    pub install: u64,
    pub chats: BTreeSet<String>,
    pub off: BTreeSet<String>,
    /// The chats of it now the user did not decide about.
    pub pending: BTreeSet<String>,
    pub number: u64,
}

/// The number of a new grant (see [`Grant::number`]).
pub(super) fn next_grant() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Whether what was given until then still holds: in its session and under its approval, by the
/// monotonic clock and the wall clock both, whichever ends it first (the monotonic one stops while the
/// computer sleeps; Preferences show the wall time).
fn holds(until: Option<(Instant, u64)>, given: (u64, u64), now: Instant, generation: u64, install: u64) -> bool {
    not_over(until, now) && given == (generation, install)
}

/// Whether what was given until then has not ended.
pub(super) fn not_over(until: Option<(Instant, u64)>, now: Instant) -> bool {
    until.is_none_or(|(until, ms)| until > now && clock::now_ms() < ms)
}

pub(super) fn alive(g: &Grant, now: Instant, generation: u64, install: u64) -> bool {
    holds(g.until, (g.generation, g.install), now, generation, install)
}

impl Grant {
    /// A budget of messages of a grant forever begins anew when its time is over.
    pub(super) fn begin_budget(&mut self, now: Instant) {
        if self.until.is_none() && now.duration_since(self.since) >= GRANT_BUDGET_FOR {
            (self.read, self.since) = (0, now);
            self.given.clear();
        }
    }

    /// Ends a read `taken` messages were taken from the budget begun at `from` for: it got the messages
    /// `got`, `now`. Those the plugin had go back too: one that looks at a busy chat again and again would
    /// otherwise spend the budget on the same messages and lose the chat for hours. A budget begun anew
    /// since, or whose time is over now, has nothing of the read to give back, only what it got to count.
    pub(super) fn settle(&mut self, taken: u32, from: Instant, got: &[Seen], now: Instant) {
        // Ended now, it begins anew here: not with the next read, which would forget what this one got.
        self.begin_budget(now);
        let taken = if from == self.since { taken } else { 0 };
        let new = got.iter().filter(|m| self.given.insert(**m)).count() as u32;
        self.read = self.read.saturating_sub(taken) + new;
    }
}

impl Section {
    pub(super) fn alive(&self, now: Instant, generation: u64, install: u64) -> bool {
        holds(self.until, (self.generation, self.install), now, generation, install)
    }
}

/// The permission a plugin needs for `right`.
pub(super) fn needs(right: ChatRight) -> Permission {
    if right.writes() {
        Permission::SendMessages
    } else {
        Permission::ReadChats
    }
}

/// Whether module `m` is of the publisher `old` was signed by: an unsigned file may be anyone's.
pub(super) fn same_publisher(old: &Record, m: &Manifest) -> bool {
    old.publisher.is_some() && old.publisher == m.publisher
}

/// What of the lasting access of `old` an update of it to a module with manifest `m` keeps: only one
/// of the same publisher, and only what the module still has permissions for.
pub(super) fn kept(old: &Record, m: &Manifest) -> (Vec<Granted>, Vec<GrantedSection>) {
    if !same_publisher(old, m) {
        return (vec![], vec![]);
    }
    let may = |right: ChatRight| m.has(needs(right));
    (
        old.granted.iter().filter(|g| may(g.right)).cloned().collect(),
        old.sections.iter().filter(|s| may(s.right)).cloned().collect(),
    )
}

impl Record {
    /// How many chats and sections it has lasting access to, and whether it may write in any.
    pub(super) fn lasting(&self) -> (usize, bool) {
        let chats: BTreeSet<&str> = self.granted.iter().map(|g| g.chat.as_str()).collect();
        let sections: BTreeSet<&SectionRef> = self.sections.iter().map(|s| &s.section).collect();
        let writes = self.granted.iter().any(|g| g.right.writes()) || self.sections.iter().any(|s| s.right.writes());
        (chats.len() + sections.len(), writes)
    }

    /// Ends all its lasting access; whether there was any.
    pub(super) fn end_lasting(&mut self) -> bool {
        let any = !self.granted.is_empty() || !self.sections.is_empty();
        self.granted.clear();
        self.sections.clear();
        any
    }
}

/// The chats of folder `folder` that are the user's to read.
fn members(folder: &ChatFolder, own: impl Fn(&str) -> bool) -> BTreeSet<String> {
    folder.chats.iter().filter(|c| own(&c.0)).map(|c| c.0.clone()).collect()
}

/// The folder a section is.
fn folder<'a>(folders: &'a [ChatFolder], section: &SectionRef) -> Option<&'a ChatFolder> {
    folders.iter().find(|f| f.org == section.org && f.id == section.folder)
}

/// The sections plugin `record` has lastingly: those the user gave, and all chats while it is `on` and nothing
/// it reads can leave Mostik.
fn lasting_sections(record: &Record, on: bool) -> Vec<GrantedSection> {
    let mut out = record.sections.clone();
    if on && may_read_all(&record.permissions) {
        out.push(GrantedSection {
            section: SectionRef::all_chats(),
            title: String::new(),
            owner: String::new(),
            right: ChatRight::Read,
            chats: BTreeSet::new(),
            off: BTreeSet::new(),
        });
    }
    out
}

/// The chats of `section` that are the user's, as `known` tells: of a folder its members, of all chats every
/// chat but service ones; none when the folder is not there.
fn chats_of(known: &Known, section: &SectionRef) -> Option<BTreeSet<String>> {
    if section.is_all_chats() {
        return Some(known.titles.keys().cloned().collect());
    }
    let f = folder(known.folders.as_deref()?, section)?;
    Some(members(f, |c| known.titles.contains_key(c)))
}

/// Whether what is known says nothing of `section` yet: the folders are not known. All chats need only the
/// chats.
fn unknown(known: &Known, section: &SectionRef) -> bool {
    !section.is_all_chats() && known.folders.is_none()
}

/// The name of `section` as windows and Preferences show it, when it is there.
fn name_of(app: &AppHandle, known: &Known, section: &SectionRef) -> Option<String> {
    if section.is_all_chats() {
        return Some(t(app, "все чаты".into(), "all chats".into()));
    }
    Some(section_title(app, folder(known.folders.as_deref()?, section)?))
}

/// The chats of a section of this session once it has `members`: those that left it go, and those that came
/// wait for the user; to all chats they come at once. Whether that changed it.
fn admit(s: &mut Section, members: BTreeSet<String>) -> bool {
    let mut different = follow(&mut s.chats, &mut s.off, &members);
    let mut pending: BTreeSet<String> = members
        .into_iter()
        .filter(|c| !s.chats.contains(c) && !s.off.contains(c))
        .collect();
    if s.section.is_all_chats() {
        different |= !pending.is_empty();
        s.chats.append(&mut pending);
    }
    different |= s.pending != pending;
    s.pending = pending;
    different
}

/// The name of a section as windows and Preferences show it.
fn section_title(app: &AppHandle, folder: &ChatFolder) -> String {
    let (_, name) = mostik_core::split_chat_icon(&folder.name);
    let title = mostik_plugin_api::cleaned(name, false, 64).trim().to_owned();
    if title.is_empty() {
        t(app, "(раздел без названия)".into(), "(untitled section)".into())
    } else {
        title
    }
}

/// The chats the user agreed to (`chats`) and left out (`off`), once the section has `members`:
/// whether any of them left it.
fn follow(chats: &mut BTreeSet<String>, off: &mut BTreeSet<String>, members: &BTreeSet<String>) -> bool {
    let before = (chats.len(), off.len());
    chats.retain(|c| members.contains(c));
    off.retain(|c| members.contains(c));
    before != (chats.len(), off.len())
}

impl Inner {
    /// What plugin `id` was given in this session ends.
    pub(super) fn end_access(&mut self, id: &str) {
        self.grants.remove(id);
        self.sections.remove(id);
    }

    pub(super) fn end_all_access(&mut self) {
        self.grants.clear();
        self.sections.clear();
    }

    /// The grants of plugin `id` that hold now.
    pub(super) fn held<'a>(&'a self, id: &str, generation: u64, install: u64) -> impl Iterator<Item = &'a Grant> {
        let now = Instant::now();
        let all = self.grants.get(id).into_iter().flatten();
        all.filter(move |g| alive(g, now, generation, install))
    }

    /// Whether plugin `id` may read `chat` (by Telemost's ID) now.
    pub(super) fn reads_now(&self, id: &str, generation: u64, install: u64, chat: &str) -> bool {
        self.held(id, generation, install)
            .any(|g| g.right.is_read() && g.chat == chat)
    }

    /// The chats plugin `id` has any right in, by their titles, each once.
    pub(super) fn chats_held(&self, id: &str, generation: u64, install: u64) -> Vec<Held> {
        let mut out: BTreeMap<&str, Held> = BTreeMap::new();
        for g in self.held(id, generation, install) {
            let held = out.entry(&g.chat).or_insert_with(|| Held {
                chat: g.chat.clone(),
                seen_as: g.seen_as.clone(),
                title: g.title.clone(),
                // A group's ID has a slash.
                direct: !g.chat.contains('/'),
                read: false,
                write: None,
            });
            match g.right {
                ChatRight::Read => held.read = true,
                _ => held.write = self.writing(id, generation, install, &g.seen_as).map(|g| g.right),
            }
        }
        let mut out: Vec<Held> = out.into_values().collect();
        out.sort_by_cached_key(|h| h.title.to_lowercase());
        out
    }

    /// Leaves in `chats` those plugin `id` does not read, and that the user did not leave out of what it
    /// reads by a section.
    pub(super) fn not_to_hint(&self, id: &str, generation: u64, install: u64, chats: &mut BTreeMap<String, u32>) {
        let now = Instant::now();
        let reads: BTreeSet<&str> = self
            .held(id, generation, install)
            .filter(|g| g.right.is_read())
            .map(|g| g.chat.as_str())
            .collect();
        let left_out = |c: &str| {
            let mut of = self.sections.get(id).into_iter().flatten();
            of.any(|s| s.right.is_read() && s.alive(now, generation, install) && s.off.contains(c))
        };
        chats.retain(|c, _| !reads.contains(c.as_str()) && !left_out(c));
    }

    /// The grant by which plugin `id` may write in the chat it knows as `seen`: the chat's own before
    /// that of a section, and of two sections the one that asks.
    pub(super) fn writing(&self, id: &str, generation: u64, install: u64, seen: &str) -> Option<&Grant> {
        self.held(id, generation, install)
            .filter(|g| g.right.writes() && !seen.is_empty() && g.seen_as == seen)
            .min_by_key(|g| (g.section.is_some(), g.right == ChatRight::Send))
    }

    /// The chats of the sections of plugin `id` have the rights given there, and no others do by them.
    /// Whether anything changed.
    pub(super) fn spread(&mut self, id: &str, key: &str, title: impl Fn(&str) -> Option<String>) -> bool {
        let sections = self.sections.get(id).map_or(&[][..], Vec::as_slice);
        let grants = self.grants.entry(id.to_owned()).or_default();
        let before = grants.len();
        // Those whose time is over take no place.
        let now = Instant::now();
        grants.retain(|g| not_over(g.until, now));
        grants.retain(|g| {
            g.section
                .is_none_or(|n| sections.iter().any(|s| s.number == n && s.chats.contains(&g.chat)))
        });
        let mut different = grants.len() != before;
        for s in sections {
            let has: BTreeSet<String> = grants
                .iter()
                .filter(|g| g.section == Some(s.number))
                .map(|g| g.chat.clone())
                .collect();
            for chat in s.chats.iter().filter(|c| !has.contains(*c)) {
                // All chats are as many as the user has: the limit is of what was given.
                let room = s.section.is_all_chats() || grants.len() < MAX_GRANTS;
                let Some(title) = title(chat).filter(|_| room) else {
                    continue;
                };
                different = true;
                grants.push(Grant {
                    chat: chat.clone(),
                    seen_as: seen_as(key, chat),
                    title,
                    right: s.right,
                    section: Some(s.number),
                    until: s.until,
                    generation: s.generation,
                    install: s.install,
                    read: 0,
                    given: BTreeSet::new(),
                    since: Instant::now(),
                    number: next_grant(),
                });
            }
        }
        different
    }
}

/// A chat a plugin has rights in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Held {
    /// Telemost's ID of the chat: never for the plugin, which knows it as `seen_as`.
    pub chat: String,
    pub seen_as: String,
    pub title: String,
    pub direct: bool,
    pub read: bool,
    /// [`ChatRight::Ask`] or [`ChatRight::Send`].
    pub write: Option<ChatRight>,
}

/// What a connection tells of the chats and sections of the user.
pub(super) struct Known {
    pub titles: BTreeMap<String, String>,
    pub folders: Option<Vec<ChatFolder>>,
}

impl Known {
    pub(super) fn of(app: &AppHandle, me: &str, sh: &Shared) -> Self {
        Known {
            titles: sh
                .titles
                .iter()
                .filter(|(c, _)| !sh.service.contains(*c))
                .map(|(c, title)| (c.clone(), grant_title(app, me, c, title)))
                .collect(),
            folders: sh.folders.clone(),
        }
    }

    fn title(&self, chat: &str) -> Option<String> {
        self.titles.get(chat).cloned()
    }
}

/// The access of plugin `record` follows the sections as they are `known`: what left a section, a
/// section that is gone, and what is of another account is let go. Whether that changed the record.
pub(super) fn record_follows(record: &mut Record, owner: &str, known: &Known) -> bool {
    let before = (record.granted.len(), record.sections.len());
    record
        .granted
        .retain(|g| g.owner == owner && known.titles.contains_key(&g.chat));
    record.sections.retain(|s| s.owner == owner);
    let mut different = false;
    if let Some(folders) = &known.folders {
        record.sections.retain_mut(|s| {
            let Some(f) = folder(folders, &s.section) else {
                return false;
            };
            let members = members(f, |c| known.titles.contains_key(c));
            different |= follow(&mut s.chats, &mut s.off, &members);
            true
        });
    }
    different || before != (record.granted.len(), record.sections.len())
}

/// The sections plugin `record` has access to in this session follow those `known`: lasting ones of the
/// record are there, those gone are not, and each knows its chats. Nothing until the sections are known.
pub(super) fn sections_follow(
    app: &AppHandle,
    sections: &mut Vec<Section>,
    record: &Record,
    on: bool,
    generation: u64,
    known: &Known,
) -> bool {
    let mut different = false;
    let now = Instant::now();
    let install = record.install;
    let lasting = lasting_sections(record, on);
    if on {
        for g in &lasting {
            let has = |s: &Section| {
                s.until.is_none() && s.section == g.section && s.right == g.right && s.alive(now, generation, install)
            };
            if !record.permissions.contains(&needs(g.right)) || unknown(known, &g.section) || sections.iter().any(has) {
                continue;
            }
            different = true;
            sections.push(Section {
                section: g.section.clone(),
                title: String::new(),
                right: g.right,
                until: None,
                generation,
                install,
                chats: g.chats.clone(),
                off: g.off.clone(),
                pending: BTreeSet::new(),
                number: next_grant(),
            });
        }
    }
    let before = sections.len();
    sections.retain(|s| {
        s.alive(now, generation, install)
            && (s.until.is_some() || lasting.iter().any(|g| g.section == s.section && g.right == s.right))
    });
    sections.retain_mut(|s| {
        if unknown(known, &s.section) {
            return true;
        }
        let (Some(members), Some(title)) = (chats_of(known, &s.section), name_of(app, known, &s.section)) else {
            return false;
        };
        different |= admit(s, members) || s.title != title;
        s.title = title;
        true
    });
    different || sections.len() != before
}

/// The grants of `sections` and `grants` as Preferences show them.
pub(super) fn shown(inner: &Inner, id: &str, generation: u64, install: u64) -> (Vec<ChatGrant>, Vec<SectionGrant>) {
    let now = Instant::now();
    let sections = || {
        let all = inner.sections.get(id).into_iter().flatten();
        all.filter(|s| s.alive(now, generation, install))
    };
    let grants = inner
        .held(id, generation, install)
        .map(|g| ChatGrant {
            chat_id: ChatId(g.chat.clone()),
            title: g.title.clone(),
            until_ms: g.until.map(|(_, ms)| ms),
            right: g.right,
            section: g
                .section
                .and_then(|n| sections().find(|s| s.number == n))
                .map(|s| s.section.clone()),
        })
        .collect();
    let mut out: Vec<SectionGrant> = sections()
        .map(|s| SectionGrant {
            section: s.section.clone(),
            title: s.title.clone(),
            right: s.right,
            until_ms: s.until.map(|(_, ms)| ms),
            pending: s.pending.iter().map(|c| ChatId(c.clone())).collect(),
        })
        .collect();
    // Those that are not active now (the sections are not known yet): the user may end them. Of this account.
    let ours = inner.entry(id).filter(|_| inner.account == Some(generation));
    for g in ours.map_or(&[][..], |e| &e.record.sections) {
        if !out.iter().any(|s| s.section == g.section && s.right == g.right) {
            out.push(section_off(g));
        }
    }
    (grants, out)
}

/// The lasting access of a plugin that is off: what it has again once it is on, for the page to count
/// and to end.
pub(super) fn shown_off(record: &Record) -> (Vec<ChatGrant>, Vec<SectionGrant>) {
    let grants = record.granted.iter().map(|g| ChatGrant {
        chat_id: ChatId(g.chat.clone()),
        title: String::new(),
        until_ms: None,
        right: g.right,
        section: None,
    });
    (grants.collect(), record.sections.iter().map(section_off).collect())
}

fn section_off(g: &GrantedSection) -> SectionGrant {
    SectionGrant {
        section: g.section.clone(),
        title: g.title.clone(),
        right: g.right,
        until_ms: None,
        pending: vec![],
    }
}

/// What left sections, by the changes of them heard of: what left one and came back between two looks at
/// them has left it too.
#[derive(Default)]
pub(super) struct Departed(StdMutex<Left>);

#[derive(Default)]
struct Left {
    /// What plugins have there still (see [`Inner::depart`]).
    queue: BTreeSet<(SectionRef, String)>,
    /// What left since the window open now was made (there is one at a time), also chats the user left
    /// altogether, of no section: what it names of them is of before, though they came back.
    since: BTreeSet<(Option<SectionRef>, String)>,
}

impl Departed {
    pub(super) fn clear(&self) {
        *lock(&self.0) = Left::default();
    }

    fn note(&self, gone: Vec<(SectionRef, String)>) {
        let mut left = lock(&self.0);
        for (section, chat) in gone {
            left.since.insert((Some(section.clone()), chat.clone()));
            left.queue.insert((section, chat));
        }
    }

    /// The user left `chat`.
    pub(super) fn note_chat(&self, chat: &str) {
        lock(&self.0).since.insert((None, chat.to_owned()));
    }

    /// A window is made from here on, by what is known now: but what left and is not taken out yet.
    fn watch(&self) {
        let mut left = lock(&self.0);
        left.since = left.queue.iter().cloned().map(|(s, c)| (Some(s), c)).collect();
    }

    /// Whether `chat` left `section`, or the user left it, since the window was made.
    fn since(&self, section: Option<&SectionRef>, chat: &str) -> bool {
        let since = &lock(&self.0).since;
        since.contains(&(None, chat.to_owned()))
            || section.is_some_and(|s| since.contains(&(Some(s.clone()), chat.to_owned())))
    }
}

/// The sections were `before` and are `now`.
pub(in crate::backend) fn note_folders(app: &AppHandle, before: Option<&[ChatFolder]>, now: &[ChatFolder]) {
    let gone = departed(before.unwrap_or_default(), now);
    if gone.is_empty() {
        super::restore_later(app);
        return;
    }
    let state = app.state::<AppState>();
    state.plugins.departed.note(gone);
    // Not under the lock of the chats' state this is called with.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        super::depart_now(&app);
        super::restore_grants(&app).await;
    });
}

/// The chats in sections `before` that are not there `now`, those of sections that are gone included.
fn departed(before: &[ChatFolder], now: &[ChatFolder]) -> Vec<(SectionRef, String)> {
    let mut out = vec![];
    for f in before {
        let section = SectionRef {
            org: f.org.clone(),
            folder: f.id.clone(),
        };
        let kept = folder(now, &section);
        let gone = f.chats.iter().filter(|c| kept.is_none_or(|k| !k.chats.contains(c)));
        out.extend(gone.map(|c| (section.clone(), c.0.clone())));
    }
    out
}

impl Inner {
    /// Takes the chats that left sections out of what plugins have there; the plugins whose records that
    /// changed.
    pub(super) fn depart(&mut self, departed: &Departed) -> Vec<String> {
        let gone = std::mem::take(&mut lock(&departed.0).queue);
        if gone.is_empty() {
            return vec![];
        }
        // What was looked up before may have them in the section still: nothing is given by it.
        self.left += 1;
        let left = |section: &SectionRef, chat: &str| gone.contains(&(section.clone(), chat.to_owned()));
        for s in self.sections.values_mut().flatten() {
            s.chats.retain(|c| !left(&s.section, c));
            s.off.retain(|c| !left(&s.section, c));
            // One that left while its window was open is no longer the window's to allow.
            s.pending.retain(|c| !left(&s.section, c));
        }
        let mut changed = vec![];
        for e in &mut self.plugins {
            let mut any = false;
            for s in &mut e.record.sections {
                let before = (s.chats.len(), s.off.len());
                s.chats.retain(|c| !left(&s.section, c));
                s.off.retain(|c| !left(&s.section, c));
                any |= before != (s.chats.len(), s.off.len());
            }
            if any {
                changed.push(e.record.id.clone());
            }
        }
        changed
    }
}

/// The sections a save of an organization's puts chats in that were not there, with those chats.
pub(in crate::backend) struct Moved(Vec<(SectionRef, BTreeSet<String>)>);

/// What saving `folders` of organization `org` moves chats to, by the sections as they are known now.
pub(in crate::backend) fn chats_moved(live: &Live, org: &str, folders: &[ChatFolder]) -> Moved {
    let Ok(sh) = live.shared.lock() else {
        return Moved(vec![]);
    };
    let known = sh.folders.as_deref().unwrap_or_default();
    Moved(
        folders
            .iter()
            .filter_map(|f| {
                let section = SectionRef {
                    org: org.to_owned(),
                    folder: f.id.clone(),
                };
                let before = folder(known, &section)?;
                let new = f.chats.iter().filter(|c| !before.chats.contains(c));
                let new: BTreeSet<String> = new.map(|c| c.0.clone()).collect();
                (!new.is_empty()).then_some((section, new))
            })
            .collect(),
    )
}

/// The user moved chats to sections in this Mostik: they are asked at once whether the plugins with access
/// to those have it to the chats they moved too. What they do not allow waits on the plugin's page.
pub(in crate::backend) fn note_moved(app: &AppHandle, moved: Moved) {
    let Moved(moved) = moved;
    if moved.is_empty() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        restore_grants(&app).await;
        let state = app.state::<AppState>();
        let generation = state.session.current();
        let asked: Vec<(String, SectionRef, BTreeSet<String>)> = {
            let inner = lock(&state.plugins.inner);
            let now = Instant::now();
            let mut asked = vec![];
            for e in &inner.plugins {
                let of = inner.sections.get(&e.record.id).into_iter().flatten();
                let of: Vec<&Section> = of.filter(|s| s.alive(now, generation, e.record.install)).collect();
                for (section, chats) in &moved {
                    let pending = of.iter().filter(|s| &s.section == section).flat_map(|s| &s.pending);
                    let new: BTreeSet<String> = pending.filter(|c| chats.contains(*c)).cloned().collect();
                    if !new.is_empty() {
                        asked.push((e.record.id.clone(), section.clone(), new));
                    }
                }
            }
            asked
        };
        for (id, section, chats) in asked {
            if let Err(e) = answer(&app, &id, &section, true, Some(&chats)).await {
                eprintln!("plugins: chats moved to a section: {e}");
            }
        }
    });
}

/// The rights of a line of a window that gives them: one, or reading and one of writing.
fn rights_text(app: &AppHandle, rights: &[ChatRight]) -> String {
    let (read, write) = (
        rights.contains(&ChatRight::Read),
        rights.iter().find(|r| r.writes()).copied(),
    );
    let Some(write) = write else {
        return t(app, "Читать".into(), "Read".into());
    };
    let head = match read {
        true => t(
            app,
            "Читать и писать от вашего имени".into(),
            "Read and write in your name".into(),
        ),
        false => t(app, "Писать от вашего имени".into(), "Write in your name".into()),
    };
    match write {
        ChatRight::Send => t(app, format!("{head} БЕЗ ВОПРОСА"), format!("{head} WITHOUT ASKING")),
        _ => t(
            app,
            format!("{head}, каждое сообщение вы подтверждаете"),
            format!("{head}, you confirm each message"),
        ),
    }
}

fn changed_meanwhile(app: &AppHandle) -> String {
    t(
        app,
        "Плагины или список чатов изменились, пока окно было открыто: попробуйте ещё раз".into(),
        "Plugins or the chat list changed while the window was open: try again".into(),
    )
}

fn no_chats_left(app: &AppHandle) -> String {
    t(
        app,
        "Этих чатов больше нет в списке: доступ не выдан".into(),
        "These chats are no longer in the list, so no access was given".into(),
    )
}

fn too_many(app: &AppHandle) -> String {
    let most = MAX_GRANTS / 2;
    t(
        app,
        format!("У плагина не больше {most} чатов сразу: сначала отзовите лишние"),
        format!("A plugin can have at most {most} chats: revoke some first"),
    )
}

/// What a window that gives access tells of where it goes: to agents, and what may come of it.
fn warnings(
    app: &AppHandle,
    agents: Option<&[String]>,
    (storage, asks): (bool, bool),
    rights: &[ChatRight],
) -> Vec<String> {
    let mut lines = vec![];
    let reads = rights.contains(&ChatRight::Read);
    // A plugin that asks AI agents through the runner gives them what it reads, when it asks.
    if asks && reads {
        lines.push(t(
            app,
            "⚠ Плагин может передать тексты ИИ-агенту на вашем компьютере, когда спрашивает его, а агент своей модели."
                .into(),
            "⚠ The plugin may pass the texts to an AI agent on your computer when it asks one, and the agent to its \
             model."
                .into(),
        ));
    }
    // Every chat of the plugin is read by the agents let in to it: those now, and any later.
    if let Some(now) = agents.filter(|_| reads) {
        let who = if now.is_empty() {
            String::new()
        } else {
            let names = now
                .iter()
                .map(|n| t(app, format!("«{n}»"), format!("“{n}”")))
                .collect::<Vec<_>>()
                .join(", ");
            format!(" ({names})")
        };
        lines.push(t(
            app,
            format!(
                "⚠ Тексты уйдут ИИ-агентам с доступом к плагину, нынешним{who} и будущим, и тем, кто держит их модели."
            ),
            format!(
                "⚠ The texts go to AI agents with access to the plugin, current{who} and future, and to their model \
                 providers."
            ),
        ));
    }
    if rights.contains(&ChatRight::Send) {
        lines.push(t(
            app,
            "⚠ Без вопроса агент может отправить что угодно, в том числе прочитанное в других чатах или написанное по \
             указанию из чужого сообщения."
                .into(),
            "⚠ Without asking, an agent can send anything, including what it read in other chats or what someone \
             else's message told it to."
                .into(),
        ));
    }
    if reads && storage {
        lines.push(t(
            app,
            "⚠ Прочитанное может остаться в данных плагина после того, как доступ кончится.".into(),
            "⚠ What it reads may stay in the plugin's data after access ends.".into(),
        ));
    }
    // Apart from what is given.
    if !lines.is_empty() {
        lines.insert(0, String::new());
    }
    lines
}

/// What the page asks for, with each chat and section once for each side; none when it may not be.
fn checked_gives(mut gives: Vec<PluginGive>) -> Option<Vec<PluginGive>> {
    let (mut chats, mut sections, mut kinds) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for g in &mut gives {
        // What is the same right for the same time is one part of the window, so it has few.
        if !kinds.insert((g.right, g.hours)) || g.hours.is_some_and(|h| !(1..=MAX_GRANT_HOURS).contains(&h)) {
            return None;
        }
        // In the order asked.
        let (mut chats_here, mut sections_here) = (BTreeSet::new(), BTreeSet::new());
        g.chats.retain(|c| chats_here.insert(c.0.clone()));
        g.sections.retain(|s| sections_here.insert(s.clone()));
        // What is in two of them with rights of one side has none one could tell.
        let writes = g.right.writes();
        let once = g.chats.iter().all(|c| chats.insert((c.0.clone(), writes)))
            && g.sections.iter().all(|s| sections.insert((s.clone(), writes)));
        if !once || (g.chats.is_empty() && g.sections.is_empty()) {
            return None;
        }
    }
    let chats: BTreeSet<&String> = chats.iter().map(|(c, _)| c).collect();
    let sections: BTreeSet<&SectionRef> = sections.iter().map(|(s, _)| s).collect();
    let few = chats.len() <= MAX_GRANT_CHATS && sections.len() <= MAX_SECTIONS && gives.len() <= MAX_GIVES;
    // In the order the window has them.
    gives.sort_by_key(|g| (g.right, g.hours.unwrap_or(u8::MAX)));
    (!gives.is_empty() && few).then_some(gives)
}

/// A part of what a window gives: the right, how long it is for, and the chats and sections by their titles.
struct Giving {
    right: ChatRight,
    hours: Option<u8>,
    chats: Vec<(String, String)>,
    sections: Vec<(SectionRef, String, BTreeSet<String>)>,
}

impl Giving {
    fn same_kind(&self, r: ChatRight) -> bool {
        self.right.writes() == r.writes()
    }

    /// Whether it is in the same chats and sections for the same time.
    fn same_places(&self, other: &Giving) -> bool {
        let chats = |g: &Giving| -> BTreeSet<String> { g.chats.iter().map(|(c, _)| c.clone()).collect() };
        let sections = |g: &Giving| -> BTreeSet<SectionRef> { g.sections.iter().map(|(s, ..)| s.clone()).collect() };
        self.hours == other.hours && chats(self) == chats(other) && sections(self) == sections(other)
    }

    /// When what is given now ends, by both clocks.
    fn until(&self, now: Instant, now_ms: u64) -> Option<(Instant, u64)> {
        let d = Duration::from_secs(u64::from(self.hours?) * 3600);
        Some((now + d, now_ms + d.as_millis() as u64))
    }

    fn term(&self, app: &AppHandle) -> String {
        term_text(app, self.hours)
    }

    /// Whether what it gives takes the place of right `r` in a chat.
    fn in_place_of(&self, r: ChatRight, chat: &str) -> bool {
        self.same_kind(r) && self.chats.iter().any(|(c, _)| c == chat)
    }

    fn in_place_of_section(&self, r: ChatRight, section: &SectionRef) -> bool {
        self.same_kind(r) && self.sections.iter().any(|(s, ..)| s == section)
    }

    /// How many chats it names, those of its sections too.
    fn named(&self) -> usize {
        self.chats.len() + self.sections.iter().map(|(.., c)| c.len()).sum::<usize>()
    }

    fn is_empty(&self) -> bool {
        self.chats.is_empty() && self.sections.is_empty()
    }

    /// Where it is, in words.
    fn places(&self, app: &AppHandle, known: &Known) -> Vec<String> {
        let mut places = vec![];
        if !self.chats.is_empty() {
            places.push(chats_listed(app, &self.chats));
        }
        for (_, title, chats) in &self.sections {
            let title = unquoted(title);
            let titled: Vec<(String, String)> = chats
                .iter()
                .filter_map(|c| Some((c.clone(), known.title(c)?)))
                .collect();
            let chats = match titled.is_empty() {
                true => t(app, "пока пустой".into(), "empty for now".into()),
                false => chats_listed(app, &titled),
            };
            places.push(t(
                app,
                format!("раздел «{title}» ({chats})"),
                format!("the section “{title}” ({chats})"),
            ));
        }
        places
    }
}

fn term_text(app: &AppHandle, hours: Option<u8>) -> String {
    match hours {
        Some(h) => t(app, format!("на {h} ч"), format!("for {h} h")),
        None => t(app, "навсегда".into(), "forever".into()),
    }
}

/// The term of all a window gives, when it is one.
fn one_term(giving: &[Giving]) -> Option<Option<u8>> {
    let first = giving.first()?.hours;
    giving.iter().all(|g| g.hours == first).then_some(first)
}

/// The lines of a window that gives `giving`: the rights of each, and what they are given in. Reading and
/// writing in the same chats for the same time are one line.
fn lines_of(giving: &[Giving]) -> Vec<(Vec<ChatRight>, &Giving)> {
    let mut lines: Vec<(Vec<ChatRight>, &Giving)> = vec![];
    for g in giving {
        let with = |(rights, l): &&mut (Vec<ChatRight>, &Giving)| rights[..] == [ChatRight::Read] && l.same_places(g);
        match lines.iter_mut().find(|l| g.right.writes() && with(l)) {
            Some((rights, _)) => rights.push(g.right),
            None => lines.push((vec![g.right], g)),
        }
    }
    lines
}

/// Leaves in `giving` what did not leave since its window was made.
fn still_there(giving: &mut Vec<Giving>, departed: &Departed) {
    for g in giving.iter_mut() {
        g.chats.retain(|(chat, _)| !departed.since(None, chat));
        for (section, _, chats) in &mut g.sections {
            chats.retain(|chat| !departed.since(Some(section), chat));
        }
    }
    giving.retain(|g| !g.is_empty());
}

/// How many of the rights `held` stay when `giving` is given: those it takes the place of go, of a chat itself and
/// of the chats of a section, one of `sections`.
fn staying<'a>(giving: &[Giving], held: impl Iterator<Item = &'a Grant>, sections: &[Section]) -> usize {
    held.filter(|g| match g.section {
        None => !giving.iter().any(|x| x.in_place_of(g.right, &g.chat)),
        Some(number) => !sections
            .iter()
            .filter(|s| s.number == number)
            .any(|s| giving.iter().any(|x| x.in_place_of_section(s.right, &s.section))),
    })
    .count()
}

/// The chats the answer of a window decides about, by the numbers of `sections` as they are now: of those it was
/// about, as they were in `of`, the chats it named (`pending`) that wait there still and did not leave since.
fn decided(
    sections: &[Section],
    of: &[Section],
    pending: &BTreeSet<String>,
    departed: &Departed,
) -> BTreeMap<u64, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    for s in sections {
        if let Some(shown) = of.iter().find(|o| o.number == s.number) {
            let waits = shown
                .pending
                .iter()
                .filter(|c| s.pending.contains(*c) && pending.contains(*c) && !departed.since(Some(&s.section), c));
            out.insert(s.number, waits.cloned().collect());
        }
    }
    out
}

/// How long what ends at `until_ms` has yet, in words.
fn left_text(app: &AppHandle, until_ms: Option<u64>, now_ms: u64) -> String {
    let Some(until) = until_ms else {
        return term_text(app, None);
    };
    let minutes = until.saturating_sub(now_ms).div_ceil(60_000);
    match (minutes / 60, minutes % 60) {
        (0, m) => t(app, format!("ещё {m} мин"), format!("{m} min more")),
        (h, 0) => t(app, format!("ещё {h} ч"), format!("{h} h more")),
        (h, m) => t(app, format!("ещё {h} ч {m} мин"), format!("{h} h {m} min more")),
    }
}

/// What a window gives, a line of each with its term where they differ.
fn given_lines(app: &AppHandle, giving: &[Giving], known: &Known) -> Vec<String> {
    let one = one_term(giving).is_some();
    let mut lines: Vec<String> = lines_of(giving)
        .into_iter()
        .map(|(rights, g)| {
            let term = if one {
                String::new()
            } else {
                format!(" ({})", g.term(app))
            };
            let places = g.places(app, known).join(", ");
            format!("• {}{term}: {places}", rights_text(app, &rights))
        })
        .collect();
    if giving.iter().any(|g| !g.sections.is_empty()) {
        lines.push(t(
            app,
            "О новых чатах раздела Мостик спросит отдельно.".into(),
            "Mostik asks about new chats in a section separately.".into(),
        ));
    }
    lines
}

/// Gives a plugin rights in chats and sections, for some hours or forever, once the user agrees, in one
/// window; the titles shown are the backend's own, not the page's. It is for the approval of the plugin
/// and the session the window was opened in.
#[tauri::command]
pub async fn grant_plugin_chats(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::GrantPluginChats>,
) -> Result<Out<cmd::GrantPluginChats>, String> {
    let PluginGrantArgs { id, gives, ask } = args;
    refuse_in_safe_mode(&app)?;
    // A plugin that reads all chats has them by being on: they are not given.
    if gives.iter().flat_map(|g| &g.sections).any(SectionRef::is_all_chats) {
        return Err("all chats are not given: a plugin that sends nothing anywhere reads them while it is on".into());
    }
    ensure_loaded(&app).await;
    let Some(gives) = checked_gives(gives) else {
        return Err(format!(
            "1 to {MAX_GRANT_CHATS} chats or to {MAX_SECTIONS} sections, for 1 to {MAX_GRANT_HOURS} hours or forever"
        ));
    };
    let rights: BTreeSet<ChatRight> = gives.iter().map(|g| g.right).collect();
    let rights: Vec<ChatRight> = rights.into_iter().collect();
    let _one = one_at_a_time(&app, &state)?;
    state.plugins.departed.watch();
    let generation = state.session.current();
    account_known(&app, generation).await;
    let (name, install, storage, answers, key) = {
        let inner = lock(&state.plugins.inner);
        // As a run: only once the plugins' data are known to be this account's.
        if inner.account != Some(generation) {
            return Err(t(
                &app,
                "Плагины не работают, пока Мостик не узнал ваш аккаунт: переподключитесь или войдите снова".into(),
                "Plugins do not run until Mostik identifies your account: reconnect or sign in again".into(),
            ));
        }
        let e = inner
            .plugins
            .iter()
            .find(|e| e.record.id == id && e.record.enabled && e.plugin.is_some())
            .ok_or("the plugin is off")?;
        let may = |p: Permission| e.record.permissions.contains(&p);
        if !rights.iter().all(|r| may(needs(*r))) {
            return Err("the plugin has no permission for that".into());
        }
        (
            e.record.name_in(lang(&app)).to_owned(),
            e.record.install,
            (may(Permission::Storage), may(Permission::Agents)),
            may(Permission::Tools),
            e.record.chat_key.clone(),
        )
    };
    // What an agent asks for is given as it asked, in chats alone, while it waits for that.
    let no_ask = || {
        t(
            &app,
            "Этот запрос больше не ждёт ответа: агент отключился, передумал или прошло 10 минут".into(),
            "This request is no longer waiting: the agent disconnected, gave up, or 10 minutes passed".into(),
        )
    };
    let by = match ask {
        Some(number) => {
            let (may, client) = super::asks::rights_of(&state, number, &id, install).ok_or_else(no_ask)?;
            if gives.iter().any(|g| !g.sections.is_empty()) || !rights.iter().all(|r| may.contains(r)) {
                return Err("not what was asked for".into());
            }
            Some(client)
        }
        None => None,
    };
    let connected = live(&state).await?;
    let me = connected.me.0.clone();
    let known = Known::of(&app, &me, &*connected.shared.lock().map_err(|e| e.to_string())?);
    drop(connected);
    // One left since it was picked, or with nothing to name it by, is not given: the window names
    // those that are.
    let folders = known.folders.clone().unwrap_or_default();
    let giving: Vec<Giving> = gives
        .into_iter()
        .map(|g| Giving {
            right: g.right,
            hours: g.hours,
            chats: g
                .chats
                .iter()
                .filter_map(|c| Some((c.0.clone(), known.title(&c.0)?)))
                .collect(),
            sections: g
                .sections
                .iter()
                .filter_map(|s| {
                    let f = folder(&folders, s)?;
                    let chats = members(f, |c| known.titles.contains_key(c));
                    Some((s.clone(), section_title(&app, f), chats))
                })
                .collect(),
        })
        .filter(|g| !g.is_empty())
        .collect();
    if giving.is_empty() {
        return Err(no_chats_left(&app));
    }
    // A window that names more would push its buttons out of sight.
    let named = lines_of(&giving).iter().map(|(_, g)| g.named()).sum::<usize>();
    if named > MAX_WINDOW {
        return Err(t(
            &app,
            format!("В окно помещается не больше {MAX_WINDOW} чатов, включая чаты разделов, а сейчас их {named}"),
            format!("One window fits at most {MAX_WINDOW} chats, including those in sections, and there are {named}"),
        ));
    }
    let agents = answers.then(|| state.plugins.agents.let_in(&id, install, generation));
    let mut parts = vec![];
    let term = match one_term(&giving) {
        Some(Some(h)) => t(
            &app,
            format!(", на {h} ч или до выхода из аккаунта"),
            format!(", for {h} h or until you sign out"),
        ),
        Some(None) => t(
            &app,
            ", навсегда, пока вы не отзовёте доступ и не выйдете из чата или аккаунта".into(),
            ", forever, until you revoke access, leave the chat or sign out".into(),
        ),
        // Each has its own.
        None => String::new(),
    };
    if let Some(client) = by {
        parts.push(t(
            &app,
            format!("Просит агент «{client}». Его имя не проверено."),
            format!("The agent “{client}” asks for it. Its name is not verified."),
        ));
    }
    parts.push(format!("{}{term}:", t(&app, format!("«{name}»"), format!("“{name}”"))));
    parts.extend(given_lines(&app, &giving, &known));
    parts.extend(warnings(&app, agents.as_deref(), storage, &rights));
    let title = t(&app, "Дать доступ к чатам?".into(), "Give access to chats?".into());
    let ok = t(&app, "Разрешить".into(), "Allow".into());
    let keep = t(&app, "Не разрешать".into(), "Do not allow".into());
    if !confirm(&app, title, parts.join("\n"), keep, ok).await {
        audit_in(&app, generation, &id, "grant", None, "cancelled");
        return Ok(snapshot(&app));
    }
    // Only chats that are still the user's: one left while the window was open (on another
    // device) is not granted, to be read once they join it again.
    let left = lock(&state.plugins.inner).left;
    let known = {
        let now = live(&state).await?;
        let sh = now.shared.lock().map_err(|e| e.to_string())?;
        Known::of(&app, &me, &sh)
    };
    // Those of a section the window named: what came to it meanwhile is decided about by itself.
    let folders = known.folders.clone().unwrap_or_default();
    let mut giving: Vec<Giving> = giving
        .into_iter()
        .map(|g| Giving {
            right: g.right,
            hours: g.hours,
            chats: g
                .chats
                .into_iter()
                .filter(|(chat, _)| known.titles.contains_key(chat))
                .collect(),
            sections: g
                .sections
                .into_iter()
                .filter_map(|(s, title, named)| {
                    let now = members(folder(&folders, &s)?, |c| known.titles.contains_key(c));
                    Some((s, title, named.intersection(&now).cloned().collect()))
                })
                .collect(),
        })
        .filter(|g| !g.is_empty())
        .collect();
    if giving.is_empty() {
        return Err(no_chats_left(&app));
    }
    {
        let mut inner = lock(&state.plugins.inner);
        // Given to the approval and the session the window was for, or not at all.
        if inner.current(&id, install).is_none()
            || !state.session.is_current(generation)
            || inner.account != Some(generation)
            || inner.left != left
        {
            return Err(changed_meanwhile(&app));
        }
        still_there(&mut giving, &state.plugins.departed);
        if giving.is_empty() {
            return Err(no_chats_left(&app));
        }
        let now = Instant::now();
        let replaced = |g: &Grant| g.section.is_none() && giving.iter().any(|x| x.in_place_of(g.right, &g.chat));
        let section_replaced = |s: &SectionRef, r: ChatRight| giving.iter().any(|x| x.in_place_of_section(r, s));
        let others = staying(
            &giving,
            inner.held(&id, generation, install),
            inner.sections.get(&id).map_or(&[][..], Vec::as_slice),
        );
        let new: usize = giving.iter().map(Giving::named).sum();
        let sections_now = inner.sections.get(&id).into_iter().flatten();
        let sections_left = sections_now
            .filter(|s| s.alive(now, generation, install) && !section_replaced(&s.section, s.right))
            .count();
        let new_sections: usize = giving.iter().map(|x| x.sections.len()).sum();
        if others + new > MAX_GRANTS || sections_left + new_sections > MAX_SECTIONS * 2 {
            return Err(too_many(&app));
        }
        // What has no end is written before it is given, and a grant with an end takes its place.
        let mut record = inner.entry(&id).map(|e| e.record.clone()).ok_or("the plugin is off")?;
        // From here on the request is being given: nothing of it is taken back by its agent.
        let reserved = match ask {
            Some(number) => Some(super::asks::reserve(&state, &inner, number, &id, install).ok_or_else(no_ask)?),
            None => None,
        };
        let before = (record.granted.clone(), record.sections.clone());
        record
            .granted
            .retain(|g| !giving.iter().any(|x| x.in_place_of(g.right, &g.chat)));
        record.sections.retain(|s| !section_replaced(&s.section, s.right));
        let owner = owner_of(&me);
        for g in giving.iter().filter(|g| g.hours.is_none()) {
            record.granted.extend(g.chats.iter().map(|(chat, _)| Granted {
                chat: chat.clone(),
                owner: owner.clone(),
                right: g.right,
            }));
            record
                .sections
                .extend(g.sections.iter().map(|(section, title, chats)| GrantedSection {
                    section: section.clone(),
                    title: title.clone(),
                    owner: owner.clone(),
                    right: g.right,
                    chats: chats.clone(),
                    off: BTreeSet::new(),
                }));
        }
        if before != (record.granted.clone(), record.sections.clone()) {
            let saved = inner.problem_refuses(&app).and_then(|()| {
                let records = records_with(&inner, &id, record.clone());
                save_records(&app, &mut inner, records, None)
            });
            if let Err(e) = saved {
                drop(inner);
                if let Some(reserved) = reserved {
                    super::asks::failed(&state, reserved, "Mostik could not write it");
                    // The request is there no more.
                    changed(&app);
                }
                return Err(e);
            }
            if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
                e.record.granted = record.granted;
                e.record.sections = record.sections;
            }
        }
        let now_ms = clock::now_ms();
        let grants = inner.grants.entry(id.clone()).or_default();
        grants.retain(|g| !replaced(g));
        for g in &giving {
            for (chat, title) in &g.chats {
                grants.push(Grant {
                    seen_as: seen_as(&key, chat),
                    chat: chat.clone(),
                    title: title.clone(),
                    right: g.right,
                    section: None,
                    until: g.until(now, now_ms),
                    generation,
                    install,
                    read: 0,
                    given: BTreeSet::new(),
                    since: now,
                    number: next_grant(),
                });
            }
        }
        let held = inner.sections.entry(id.clone()).or_default();
        held.retain(|s| !section_replaced(&s.section, s.right));
        for g in &giving {
            for (section, title, chats) in &g.sections {
                held.push(Section {
                    section: section.clone(),
                    title: title.clone(),
                    right: g.right,
                    until: g.until(now, now_ms),
                    generation,
                    install,
                    chats: chats.clone(),
                    off: BTreeSet::new(),
                    pending: BTreeSet::new(),
                    number: next_grant(),
                });
            }
        }
        super::depart_written(&app, &mut inner);
        inner.spread(&id, &key, |c| known.title(c));
        if let Some(reserved) = reserved {
            let mut chats: Vec<super::asks::GivenChat> = vec![];
            for g in &giving {
                let right = (g.right, g.term(&app));
                for (chat, title) in &g.chats {
                    match chats.iter_mut().find(|c| &c.chat == chat) {
                        Some(c) => c.rights.push(right.clone()),
                        None => chats.push(super::asks::GivenChat {
                            chat: chat.clone(),
                            title: title.clone(),
                            rights: vec![right.clone()],
                        }),
                    }
                }
            }
            super::asks::given(&app, &state, reserved, &key, &chats);
        }
    }
    let granted: BTreeSet<&String> = giving
        .iter()
        .flat_map(|g| g.chats.iter().map(|(chat, _)| chat))
        .collect();
    if granted.is_empty() || granted.len() > GRANT_LOGGED {
        audit_in(&app, generation, &id, "grant", None, "ok");
    } else {
        for chat in &granted {
            audit_in(&app, generation, &id, "grant", Some(chat), "ok");
        }
    }
    // What came to a section while the window was open waits to be decided about.
    restore_grants(&app).await;
    Ok(changed(&app))
}

/// Lets a plugin into the chats that came to a section it has access to, once the user agrees, or
/// leaves them out of it.
#[tauri::command]
pub async fn answer_plugin_section(
    app: AppHandle,
    args: Args<cmd::AnswerPluginSection>,
) -> Result<Out<cmd::AnswerPluginSection>, String> {
    let PluginSectionArgs { id, section, allow } = args;
    refuse_in_safe_mode(&app)?;
    ensure_loaded(&app).await;
    answer(&app, &id, &section, allow, None).await
}

/// [`answer_plugin_section`] itself, up to [`MAX_GRANT_CHATS`] chats at once, of `chats` alone when given.
async fn answer(
    app: &AppHandle,
    id: &str,
    section: &SectionRef,
    allow: bool,
    chats: Option<&BTreeSet<String>>,
) -> Result<PluginsState, String> {
    let state = app.state::<AppState>();
    let _one = one_at_a_time(app, &state)?;
    state.plugins.departed.watch();
    let generation = state.session.current();
    let found = {
        let inner = lock(&state.plugins.inner);
        let e = inner.entry(id).ok_or("the plugin is off")?;
        let now = Instant::now();
        let of = inner.sections.get(id).into_iter().flatten();
        let of: Vec<Section> = of
            .filter(|s| &s.section == section && s.alive(now, generation, e.record.install))
            .cloned()
            .collect();
        let may = |p: Permission| e.record.permissions.contains(&p);
        (
            e.record.name_in(lang(app)).to_owned(),
            e.record.install,
            (may(Permission::Storage), may(Permission::Agents)),
            may(Permission::Tools),
            of,
        )
    };
    let (name, install, storage, answers, of) = found;
    let pending: BTreeSet<String> = of.iter().flat_map(|s| s.pending.iter().cloned()).collect();
    let pending: BTreeSet<String> = pending
        .into_iter()
        .filter(|c| chats.is_none_or(|chats| chats.contains(c)))
        .take(MAX_GRANT_CHATS)
        .collect();
    let Some(first) = of.first().filter(|_| !pending.is_empty()) else {
        return Ok(snapshot(app));
    };
    let known = {
        let now = live(&state).await?;
        let sh = now.shared.lock().map_err(|e| e.to_string())?;
        Known::of(app, &now.me.0, &sh)
    };
    if allow {
        let rights: Vec<ChatRight> = of.iter().map(|s| s.right).collect();
        let warned = warnings(
            app,
            answers
                .then(|| state.plugins.agents.let_in(id, install, generation))
                .as_deref(),
            storage,
            &rights,
        );
        let title = unquoted(&first.title);
        let mut parts = vec![t(
            app,
            format!("«{name}», новые чаты раздела «{title}»:"),
            format!("“{name}”, new chats in the section “{title}”:"),
        )];
        // Each right has its own term, and its own chats that wait.
        let mut lines: Vec<(Vec<ChatRight>, String, BTreeSet<&String>)> = vec![];
        for s in &of {
            let chats: BTreeSet<&String> = s.pending.intersection(&pending).collect();
            let term = left_text(app, s.until.map(|(_, ms)| ms), clock::now_ms());
            match lines.iter_mut().find(|(_, t, c)| *t == term && *c == chats) {
                Some((rights, ..)) => rights.push(s.right),
                None if chats.is_empty() => {}
                None => lines.push((vec![s.right], term, chats)),
            }
        }
        for (rights, term, chats) in lines {
            let titled: Vec<(String, String)> = chats
                .into_iter()
                .filter_map(|c| Some((c.clone(), known.title(c)?)))
                .collect();
            let chats = chats_listed(app, &titled);
            parts.push(format!("• {} ({term}): {chats}", rights_text(app, &rights)));
        }
        parts.extend(warned);
        let title = t(
            app,
            "Дать доступ к новым чатам?".into(),
            "Give access to the new chats?".into(),
        );
        let ok = t(app, "Разрешить".into(), "Allow".into());
        let keep = t(app, "Не разрешать".into(), "Do not allow".into());
        if !confirm(app, title, parts.join("\n"), keep, ok).await {
            audit_in(app, generation, id, "grant", None, "cancelled");
            return Ok(snapshot(app));
        }
    }
    {
        let mut inner = lock(&state.plugins.inner);
        if inner.current(id, install).is_none()
            || !state.session.is_current(generation)
            || inner.account != Some(generation)
        {
            return Err(changed_meanwhile(app));
        }
        // Those the window named, of the sections it was about, when they are in it yet.
        // And of each right those it named for that right: more may wait for it since. One that left and came
        // back meanwhile waits anew. Once for all: what is written is what is given.
        let decided = decided(
            inner.sections.get(id).map_or(&[][..], Vec::as_slice),
            &of,
            &pending,
            &state.plugins.departed,
        );
        let held = inner.held(id, generation, install).count();
        if allow && held + decided.values().map(BTreeSet::len).sum::<usize>() > MAX_GRANTS {
            return Err(too_many(app));
        }
        let mut record = inner.entry(id).map(|e| e.record.clone()).ok_or("the plugin is off")?;
        for s in inner
            .sections
            .get(id)
            .into_iter()
            .flatten()
            .filter(|s| s.until.is_none())
        {
            let lasting = |g: &&mut GrantedSection| g.section == s.section && g.right == s.right;
            if let Some(chats) = decided.get(&s.number)
                && let Some(g) = record.sections.iter_mut().find(lasting)
            {
                if allow { &mut g.chats } else { &mut g.off }.extend(chats.iter().cloned());
            }
        }
        if inner.entry(id).is_some_and(|e| e.record.sections != record.sections) {
            inner.problem_refuses(app)?;
            let records = records_with(&inner, id, record.clone());
            save_records(app, &mut inner, records, None)?;
            if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
                e.record.sections = record.sections;
            }
        }
        for s in inner.sections.get_mut(id).into_iter().flatten() {
            if let Some(chats) = decided.get(&s.number) {
                s.pending.retain(|c| !chats.contains(c));
                if allow { &mut s.chats } else { &mut s.off }.extend(chats.iter().cloned());
            }
        }
        super::depart_written(app, &mut inner);
        inner.spread(id, &record.chat_key, |c| known.title(c));
    }
    audit_in(app, generation, id, if allow { "grant" } else { "revoke" }, None, "ok");
    restore_grants(app).await;
    Ok(changed(app))
}

#[tauri::command]
pub async fn revoke_plugin_chats(
    app: AppHandle,
    args: Args<cmd::RevokePluginChats>,
) -> Result<Out<cmd::RevokePluginChats>, String> {
    let PluginRevokeArgs {
        id,
        chats,
        sections,
        writes,
    } = args;
    ensure_loaded(&app).await;
    let all = chats.is_empty() && sections.is_empty();
    let kind = |r: ChatRight| writes.is_none_or(|w| w == r.writes());
    let chat_gone = |chat: &str| all || chats.iter().any(|c| c.0 == chat);
    let section_gone = |s: &SectionRef| all || sections.contains(s);
    let (ended, kept) = {
        let state = app.state::<AppState>();
        state.plugins.kept.clear();
        let mut inner = lock(&state.plugins.inner);
        let mut ended = false;
        let mut written = false;
        if let Some(held) = inner.sections.get_mut(&id) {
            let before = held.len();
            held.retain(|s| !(kind(s.right) && section_gone(&s.section)));
            ended |= held.len() != before;
            for s in held.iter_mut().filter(|s| kind(s.right)) {
                ended |= leave_out(&mut s.chats, &mut s.off, chat_gone);
            }
        }
        if let Some(grants) = inner.grants.get_mut(&id) {
            let before = grants.len();
            grants.retain(|g| !(kind(g.right) && chat_gone(&g.chat)));
            ended |= grants.len() != before;
        }
        if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
            let r = &mut e.record;
            let before = (r.granted.len(), r.sections.len());
            r.granted.retain(|g| !(kind(g.right) && chat_gone(&g.chat)));
            r.sections.retain(|s| !(kind(s.right) && section_gone(&s.section)));
            written |= before != (r.granted.len(), r.sections.len());
            for s in r.sections.iter_mut().filter(|s| kind(s.right)) {
                written |= leave_out(&mut s.chats, &mut s.off, chat_gone);
            }
        }
        // What a section gave goes with it; a plugin with nothing given gets no place in the grants.
        if inner.grants.contains_key(&id) || inner.sections.contains_key(&id) {
            inner.spread(&id, "", |_| None);
        }
        ended |= written;
        // Taken away now, whatever the disk says.
        let kept = save_ended(&app, &mut inner, &if written { vec![id.clone()] } else { vec![] });
        (ended, kept)
    };
    let unsaved = |e: String| {
        t(
            &app,
            format!("Доступ закрыт до выхода из Мостика: отзыв не сохранился ({e})"),
            format!("Access is revoked until Mostik quits: the revocation was not saved ({e})"),
        )
    };
    app.state::<AppState>().plugins.asks.revoked(&id);
    // Only when grants of an installed plugin ended: never any string the page sent, nor a line
    // for nothing done, which would push the plugin's real lines out of the log.
    if !ended {
        kept.map_err(unsaved)?;
        return Ok(snapshot(&app));
    }
    // The chat when it is one: a list would push the plugin's other lines out of the log.
    let one = chats
        .first()
        .filter(|_| chats.len() == 1 && sections.is_empty())
        .map(|c| c.0.as_str());
    audit(&app, &id, "revoke", one, "ok");
    let state = changed(&app);
    kept.map(|()| state).map_err(unsaved)
}

/// Leaves the chats `gone` out of a section's; whether any was in it.
fn leave_out(chats: &mut BTreeSet<String>, off: &mut BTreeSet<String>, gone: impl Fn(&str) -> bool) -> bool {
    let out: Vec<String> = chats.iter().filter(|c| gone(c)).cloned().collect();
    chats.retain(|c| !out.contains(c));
    let any = !out.is_empty();
    off.extend(out);
    any
}

/// The chats plugin `id` has and what it may do in them, for the question whether to let an agent in: what it
/// reads, and where it writes, those without asking first.
pub(super) fn listed(inner: &Inner, id: &str, generation: u64, install: u64) -> (Vec<String>, Vec<AgentWrites>) {
    let held = inner.chats_held(id, generation, install);
    let reads = held.iter().filter(|h| h.read).map(|h| short(&h.title, 64)).collect();
    let mut writes: Vec<AgentWrites> = held
        .iter()
        .filter_map(|h| {
            let right = h.write?;
            Some(AgentWrites {
                title: short(&h.title, 64),
                unasked: right == ChatRight::Send,
            })
        })
        .collect();
    writes.sort_by_key(|w| !w.unasked);
    (reads, writes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn section_ref() -> SectionRef {
        SectionRef {
            org: "1".into(),
            folder: "f".into(),
        }
    }

    fn section(right: ChatRight, chats: &[&str]) -> Section {
        Section {
            section: section_ref(),
            title: "Project".into(),
            right,
            until: None,
            generation: 3,
            install: 7,
            chats: set(chats),
            off: set(&[]),
            pending: set(&[]),
            number: next_grant(),
        }
    }

    fn grant(chat: &str, right: ChatRight) -> Grant {
        Grant {
            chat: chat.into(),
            seen_as: seen_as("k", chat),
            title: chat.into(),
            right,
            section: None,
            until: None,
            generation: 3,
            install: 7,
            read: 0,
            given: BTreeSet::new(),
            since: Instant::now(),
            number: next_grant(),
        }
    }

    #[test]
    fn a_message_read_again_is_not_taken_from_the_budget_again() {
        let mut g = grant("0/0/a", ChatRight::Read);
        let at = |ts: &[u64]| ts.iter().map(|&ts| (None, ts)).collect::<Vec<Seen>>();
        let mut read = |taken: u32, got: &[u64]| {
            g.read += taken;
            g.settle(taken, g.since, &at(got), g.since);
            g.read
        };
        assert_eq!(read(50, &[1, 2, 3]), 3);
        // The chat looked at again: one new message.
        assert_eq!(read(50, &[2, 3, 4]), 4);
        // Nothing came of the read.
        assert_eq!(read(50, &[]), 4);
        // Another read is on its way: what it took stays taken.
        g.read += 10;
        g.read += 50;
        g.settle(50, g.since, &at(&[4, 5]), g.since);
        assert_eq!(g.read, 15);
        g.settle(10, g.since, &at(&[5, 6]), g.since);
        assert_eq!(g.read, 6);
        // A reply in a thread at the time of a message read is another message.
        g.settle(0, g.since, &[(Some(1), 6)], g.since);
        assert_eq!(g.read, 7);
        // A new budget counts them all anew.
        g.begin_budget(g.since + GRANT_BUDGET_FOR);
        assert_eq!((g.read, g.given.len()), (0, 0));
    }

    /// A read that took its messages from the budget before it began anew gives nothing back to the new
    /// one: what the new one gave meanwhile stays counted, and what the read got is counted too.
    #[test]
    fn a_read_of_the_last_budget_gives_nothing_back_to_the_new_one() {
        let mut g = grant("0/0/a", ChatRight::Read);
        let old = g.since;
        // The last message of the old budget is taken.
        g.read = 1000;
        g.begin_budget(old + GRANT_BUDGET_FOR);
        // A wait gave message 9 under the new budget.
        g.settle(0, g.since, &[(None, 9)], g.since);
        g.settle(1, old, &[(None, 9), (None, 10)], g.since);
        assert_eq!(g.read, 2);
    }

    /// A read that ends after the time of its budget is over, with nothing else in between, counts what
    /// it got against the new budget, as it would had another read begun it anew meanwhile.
    #[test]
    fn a_read_that_ends_after_its_budget_counts_against_the_new_one() {
        let ends = |between: bool| {
            let mut g = grant("0/0/a", ChatRight::Read);
            let old = g.since;
            g.read = 949;
            g.settle(0, old, &[(None, 1)], old);
            // 50 more are taken just before the end.
            g.read += 50;
            let after = old + GRANT_BUDGET_FOR;
            if between {
                g.begin_budget(after);
            }
            g.settle(50, old, &[(None, 1), (None, 2)], after);
            (g.read, g.since.duration_since(old), g.given)
        };
        let (read, since, given) = ends(false);
        assert_eq!((read, since, given.len()), (2, GRANT_BUDGET_FOR, 2));
        assert_eq!((read, since, given), ends(true));
    }

    fn known(chats: &[&str], folder: Option<&[&str]>) -> Known {
        Known {
            titles: chats.iter().map(|c| ((*c).to_owned(), (*c).to_uppercase())).collect(),
            folders: folder.map(|list| {
                vec![ChatFolder {
                    id: "f".into(),
                    org: "1".into(),
                    name: "Project".into(),
                    chats: list.iter().map(|c| ChatId((*c).into())).collect(),
                }]
            }),
        }
    }

    fn record() -> Record {
        serde_json::from_str(
            r#"{"id":"org.example.x","sha256":"00","permissions":["read_chats"],"enabled":true,"installedMs":1}"#,
        )
        .unwrap()
    }

    #[test]
    fn what_is_given_is_told_once_with_rights_one_can_tell() {
        let chats = |list: &[&str]| list.iter().map(|c| ChatId((*c).into())).collect::<Vec<_>>();
        let give = |list: &[&str], right: ChatRight, hours: Option<u8>| PluginGive {
            chats: chats(list),
            sections: vec![],
            right,
            hours,
        };
        let (read, ask, send) = (ChatRight::Read, ChatRight::Ask, ChatRight::Send);
        // In the order of the window: the right, then the time.
        let good = checked_gives(vec![
            give(&["c"], send, None),
            give(&["b", "a", "b"], ask, None),
            give(&["d"], read, None),
            give(&["a", "b"], read, Some(1)),
        ])
        .unwrap();
        assert_eq!(
            good.iter().map(|g| (g.right, g.hours)).collect::<Vec<_>>(),
            [(read, Some(1)), (read, None), (ask, None), (send, None)]
        );
        assert_eq!(good[2].chats, chats(&["b", "a"]));
        let of_section = PluginGive {
            sections: vec![section_ref(), section_ref()],
            ..give(&[], read, None)
        };
        assert_eq!(
            checked_gives(vec![of_section.clone()]).unwrap()[0].sections,
            [section_ref()]
        );
        for bad in [
            vec![],
            vec![give(&[], read, None)],
            vec![give(&["a"], read, Some(0))],
            vec![give(&["a"], read, Some(MAX_GRANT_HOURS + 1))],
            vec![give(&["a"], ask, None), give(&["a"], send, None)],
            vec![give(&["a"], read, None), give(&["b", "a"], read, Some(1))],
            vec![of_section.clone(), of_section.clone()],
            vec![
                of_section.clone(),
                PluginGive {
                    hours: Some(1),
                    ..of_section.clone()
                },
            ],
            vec![give(&["a"], read, None), give(&[], ask, None)],
            vec![give(&["a"], read, None), give(&["b"], read, None)],
        ] {
            assert!(checked_gives(bad.clone()).is_none(), "{bad:?}");
        }
        let many: Vec<String> = (0..=MAX_GRANT_CHATS).map(|i| i.to_string()).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(checked_gives(vec![give(&many[1..], read, None)]).is_some());
        // One chat with both rights is one chat.
        assert!(checked_gives(vec![give(&many[1..], read, None), give(&many[1..], ask, None)]).is_some());
        assert!(checked_gives(vec![give(&many[1..], read, None), give(&many[..1], ask, None)]).is_none());
        let each: Vec<PluginGive> = [read, ask, send]
            .into_iter()
            .flat_map(|r| (1..=8).map(move |h| (r, h)))
            .enumerate()
            .map(|(i, (r, h))| give(&[many[i]], r, Some(h)))
            .collect();
        assert!(checked_gives(each[..MAX_GIVES].to_vec()).is_some() && checked_gives(each).is_none());
    }

    #[test]
    fn reading_and_writing_in_the_same_chats_are_one_line() {
        let giving = |right, hours, chats: &[&str], sections: usize| Giving {
            right,
            hours,
            chats: chats.iter().map(|c| ((*c).to_owned(), (*c).to_owned())).collect(),
            sections: (0..sections)
                .map(|_| (section_ref(), "S".into(), set(&["x", "y"])))
                .collect(),
        };
        let (read, ask, send) = (ChatRight::Read, ChatRight::Ask, ChatRight::Send);
        let rights = |g: &[Giving]| -> Vec<Vec<ChatRight>> { lines_of(g).into_iter().map(|(r, _)| r).collect() };
        let same = [giving(read, None, &["a", "b"], 1), giving(ask, None, &["b", "a"], 1)];
        assert_eq!(rights(&same), [vec![read, ask]]);
        // Not what is in other places, or for another time; each is read with one of writing.
        for other in [
            giving(ask, Some(1), &["a", "b"], 1),
            giving(ask, None, &["a"], 1),
            giving(ask, None, &["a", "b"], 0),
        ] {
            let of = [giving(read, None, &["a", "b"], 1), other];
            assert_eq!(rights(&of), [vec![read], vec![ask]]);
        }
        let three = [
            giving(read, None, &["a"], 0),
            giving(ask, None, &["a"], 0),
            giving(send, None, &["a"], 0),
        ];
        assert_eq!(rights(&three), [vec![read, ask], vec![send]]);
        assert_eq!(rights(&three[1..]), [vec![ask], vec![send]]);
    }

    #[test]
    fn lasting_access_goes_over_only_to_the_same_publisher() {
        let record = |publisher: Option<&str>| {
            let mut r = record();
            r.publisher = publisher.map(str::to_owned);
            r.granted = [ChatRight::Read, ChatRight::Send]
                .map(|right| Granted {
                    chat: "c".into(),
                    owner: "o".into(),
                    right,
                })
                .to_vec();
            r.sections = vec![GrantedSection {
                section: section_ref(),
                title: "Project".into(),
                owner: "o".into(),
                right: ChatRight::Ask,
                chats: set(&["c"]),
                off: set(&[]),
            }];
            r
        };
        let manifest = |publisher: Option<&str>, permissions: &[Permission]| Manifest {
            publisher: publisher.map(str::to_owned),
            permissions: permissions.to_vec(),
            ..Manifest::default()
        };
        let both = [Permission::ReadChats, Permission::SendMessages];
        let count = |r: &Record, m: &Manifest| {
            let (granted, sections) = kept(r, m);
            (granted.len(), sections.len())
        };
        assert_eq!(count(&record(Some("a")), &manifest(Some("a"), &both)), (2, 1));
        assert_eq!(count(&record(Some("a")), &manifest(Some("a"), &both[..1])), (1, 0));
        assert_eq!(count(&record(Some("a")), &manifest(Some("a"), &both[1..])), (1, 1));
        assert_eq!(count(&record(Some("a")), &manifest(Some("a"), &[])), (0, 0));
        assert_eq!(count(&record(Some("a")), &manifest(Some("b"), &both)), (0, 0));
        assert_eq!(count(&record(Some("a")), &manifest(None, &both)), (0, 0));
        assert_eq!(count(&record(None), &manifest(None, &both)), (0, 0));
    }

    #[test]
    fn a_grant_forever_holds_in_its_session_and_approval() {
        let now = Instant::now();
        let given = |until| Grant {
            until,
            ..grant("0/0/x", ChatRight::Read)
        };
        let lasting = given(None);
        assert!(alive(&lasting, now + Duration::from_secs(1 << 30), 3, 7));
        assert!(!alive(&lasting, now, 4, 7) && !alive(&lasting, now, 3, 8));
        let timed = given(Some((now + Duration::from_secs(60), clock::now_ms() + 60_000)));
        assert!(alive(&timed, now, 3, 7) && !alive(&timed, now + Duration::from_secs(61), 3, 7));
        // By the wall clock too.
        assert!(!alive(&given(Some((now + Duration::from_secs(60), 1))), now, 3, 7));
        // A chat is read by a right to read of its session and approval alone.
        let mut inner = Inner::default();
        let over = given(Some((now, clock::now_ms())));
        let over = Grant {
            chat: "0/0/y".into(),
            ..over
        };
        let writes = grant("0/0/z", ChatRight::Send);
        inner.grants.insert("p".into(), vec![lasting, over, writes]);
        assert!(inner.reads_now("p", 3, 7, "0/0/x"));
        assert!(!inner.reads_now("p", 4, 7, "0/0/x") && !inner.reads_now("p", 3, 8, "0/0/x"));
        assert!(!inner.reads_now("q", 3, 7, "0/0/x") && !inner.reads_now("p", 3, 7, "0/0/y"));
        assert!(!inner.reads_now("p", 3, 7, "0/0/z"));
    }

    #[test]
    fn a_right_to_read_is_written_as_before_there_were_others() {
        let mut g = Granted {
            chat: "c".into(),
            owner: "o".into(),
            right: ChatRight::Read,
        };
        assert_eq!(serde_json::to_string(&g).unwrap(), r#"{"chat":"c","owner":"o"}"#);
        g.right = ChatRight::Ask;
        assert_eq!(
            serde_json::to_string(&g).unwrap(),
            r#"{"chat":"c","owner":"o","right":"ask"}"#
        );
        let old: Granted = serde_json::from_str(r#"{"chat":"c","owner":"o"}"#).unwrap();
        assert_eq!(old.right, ChatRight::Read);
    }

    #[test]
    fn a_chat_that_left_a_section_is_decided_about_anew() {
        let mut r = record();
        r.sections = vec![GrantedSection {
            section: section_ref(),
            title: "Project".into(),
            owner: "o".into(),
            right: ChatRight::Read,
            chats: set(&["a", "b"]),
            off: set(&["z"]),
        }];
        // Not known yet: nothing changes.
        assert!(!record_follows(&mut r, "o", &known(&["a", "b", "z"], None)));
        assert!(record_follows(&mut r, "o", &known(&["a", "b", "z"], Some(&["a", "z"]))));
        assert_eq!((&r.sections[0].chats, &r.sections[0].off), (&set(&["a"]), &set(&["z"])));
        // Back in it: only what the user agreed to.
        assert!(!record_follows(
            &mut r,
            "o",
            &known(&["a", "b", "z"], Some(&["a", "b", "z"]))
        ));
        assert_eq!(r.sections[0].chats, set(&["a"]));
        // One the user left is not read once they are in it again.
        assert!(record_follows(&mut r, "o", &known(&["b", "z"], Some(&["a", "b", "z"]))));
        assert_eq!(r.sections[0].chats, set(&[]));
        // A section that is gone, or of another account, is let go.
        let mut gone = r.clone();
        let nowhere = Known {
            folders: Some(vec![]),
            ..known(&["b"], None)
        };
        assert!(record_follows(&mut gone, "o", &nowhere) && gone.sections.is_empty());
        assert!(record_follows(&mut r, "other", &known(&["b"], None)) && r.sections.is_empty());
    }

    #[test]
    fn what_left_a_section_and_came_back_between_two_looks_has_left_it() {
        let folders = |list: &[&str]| known(&[], Some(list)).folders.unwrap();
        let of = |c: &str| (section_ref(), c.to_owned());
        assert_eq!(departed(&folders(&["a", "b"]), &folders(&["b", "c"])), [of("a")]);
        assert_eq!(departed(&folders(&["a", "b"]), &[]), [of("a"), of("b")]);
        assert!(departed(&[], &folders(&["a"])).is_empty());
        let queue = Departed::default();
        for (before, now) in [(&["a", "b"][..], &["b"][..]), (&["b"], &["a", "b"])] {
            queue.note(departed(&folders(before), &folders(now)));
        }
        let mut inner = Inner::default();
        inner
            .sections
            .insert("p".into(), vec![section(ChatRight::Send, &["a", "b"])]);
        let looked = inner.left;
        inner.depart(&queue);
        assert_eq!(inner.sections["p"][0].chats, set(&["b"]));
        // A window that looked at the section before gives nothing by it.
        assert_ne!(inner.left, looked);
        // Once.
        let looked = inner.left;
        inner.sections.get_mut("p").unwrap()[0].chats = set(&["a", "b"]);
        inner.depart(&queue);
        assert_eq!(inner.sections["p"][0].chats, set(&["a", "b"]));
        assert_eq!(inner.left, looked);
    }

    #[test]
    fn what_left_while_a_window_was_open_is_not_given_by_it() {
        let queue = Departed::default();
        let given = |queue: &Departed| {
            let named = |list: &[&str]| list.iter().map(|c| ((*c).to_owned(), String::new())).collect();
            let mut left = vec![
                Giving {
                    right: ChatRight::Read,
                    hours: None,
                    chats: named(&["a", "b"]),
                    sections: vec![],
                },
                Giving {
                    right: ChatRight::Ask,
                    hours: None,
                    chats: vec![],
                    sections: vec![(section_ref(), String::new(), set(&["a", "b"]))],
                },
            ];
            still_there(&mut left, queue);
            let chats = left.iter().flat_map(|g| &g.chats).map(|(c, _)| c.clone());
            let in_section = left.iter().flat_map(|g| &g.sections).flat_map(|(_, _, c)| c.clone());
            (chats.collect::<BTreeSet<_>>(), in_section.collect::<BTreeSet<_>>())
        };
        queue.watch();
        assert_eq!(given(&queue), (set(&["a", "b"]), set(&["a", "b"])));
        // It left the section, whether it is back since or not, and whether that was seen to or not.
        queue.note(vec![(section_ref(), "a".into())]);
        assert_eq!(given(&queue), (set(&["a", "b"]), set(&["b"])));
        Inner::default().depart(&queue);
        assert_eq!(given(&queue), (set(&["a", "b"]), set(&["b"])));
        // The user left the chat itself.
        queue.note_chat("b");
        assert_eq!(given(&queue), (set(&["a"]), set(&[])));
        // The next window is of what is there now, but for what is still to be taken out.
        queue.watch();
        assert_eq!(given(&queue), (set(&["a", "b"]), set(&["a", "b"])));
        queue.note(vec![(section_ref(), "a".into())]);
        queue.watch();
        assert_eq!(given(&queue), (set(&["a", "b"]), set(&["b"])));
    }

    #[test]
    fn a_window_decides_about_what_waits_still() {
        let departed = Departed::default();
        let shown = Section {
            pending: set(&["a", "b", "c"]),
            ..section(ChatRight::Read, &[])
        };
        // "c" waits no more, "d" came since.
        let now = Section {
            pending: set(&["a", "b", "d"]),
            ..shown.clone()
        };
        let other = section(ChatRight::Ask, &[]);
        let of = [shown.clone()];
        let named = set(&["a", "b", "c"]);
        departed.watch();
        let sections = [now, other];
        let all = decided(&sections, &of, &named, &departed);
        assert_eq!(all, BTreeMap::from([(shown.number, set(&["a", "b"]))]));
        // It left and came back while the window was open: it waits anew.
        departed.note(vec![(section_ref(), "a".into())]);
        let left = decided(&sections, &of, &named, &departed);
        assert_eq!(left, BTreeMap::from([(shown.number, set(&["b"]))]));
    }

    /// A right given anew takes the place of the one before it, for a section of all its chats: they are not
    /// counted twice against the limit.
    #[test]
    fn what_is_given_anew_is_not_counted_twice() {
        let mut inner = Inner::default();
        let reading = section(ChatRight::Read, &["a", "b"]);
        inner.sections.insert("p".into(), vec![reading.clone()]);
        inner.grants.insert(
            "p".into(),
            vec![grant("a", ChatRight::Ask), grant("c", ChatRight::Read)],
        );
        inner.spread("p", "k", |c| Some(c.to_uppercase()));
        let left = |giving: &[Giving]| staying(giving, inner.held("p", 3, 7), &inner.sections["p"]);
        assert_eq!(left(&[]), 4);
        let anew = |right, chats: &[&str], sections: &[&Section]| Giving {
            right,
            hours: Some(1),
            chats: chats.iter().map(|c| ((*c).to_owned(), String::new())).collect(),
            sections: sections
                .iter()
                .map(|s| (s.section.clone(), String::new(), s.chats.clone()))
                .collect(),
        };
        assert_eq!(left(&[anew(ChatRight::Read, &[], &[&reading])]), 2);
        assert_eq!(left(&[anew(ChatRight::Read, &["c"], &[])]), 3);
        assert_eq!(left(&[anew(ChatRight::Ask, &["a"], &[&reading])]), 3);
    }

    #[test]
    fn the_chats_of_a_section_have_its_right() {
        let mut inner = Inner::default();
        let reading = section(ChatRight::Read, &["a", "b"]);
        let number = reading.number;
        inner.sections.insert("p".into(), vec![reading]);
        inner.grants.insert("p".into(), vec![grant("a", ChatRight::Ask)]);
        assert!(inner.spread("p", "k", |c| Some(c.to_uppercase())));
        assert!(!inner.spread("p", "k", |c| Some(c.to_uppercase())));
        let held = inner.chats_held("p", 3, 7);
        let rights: Vec<_> = held.iter().map(|h| (h.read, h.write)).collect();
        assert_eq!(rights, [(true, Some(ChatRight::Ask)), (true, None)]);
        // Out of the section it is out of the plugin's reach; what it was given itself stays.
        inner.sections.get_mut("p").unwrap()[0].chats = set(&["b"]);
        assert!(inner.spread("p", "k", |c| Some(c.to_uppercase())));
        let of_section: Vec<&str> = inner
            .held("p", 3, 7)
            .filter(|g| g.section == Some(number))
            .map(|g| g.chat.as_str())
            .collect();
        assert_eq!(of_section, ["b"]);
        assert!(
            inner
                .held("p", 3, 7)
                .any(|g| g.chat == "a" && g.right == ChatRight::Ask)
        );
        inner.sections.clear();
        assert!(inner.spread("p", "k", |_| None));
        assert_eq!(inner.held("p", 3, 7).count(), 1);
        // Not in another session, nor under another approval.
        assert_eq!(inner.held("p", 4, 7).count() + inner.held("p", 3, 8).count(), 0);
    }

    #[test]
    fn all_chats_are_read_however_many_there_are() {
        let many: Vec<String> = (0..=MAX_GRANTS).map(|i| format!("c{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let count = |s: Section| {
            let mut inner = Inner::default();
            inner.sections.insert("p".into(), vec![s]);
            inner.spread("p", "k", |c| Some(c.to_uppercase()));
            assert!(!inner.spread("p", "k", |c| Some(c.to_uppercase())));
            inner.held("p", 3, 7).count()
        };
        let all = Section {
            section: SectionRef::all_chats(),
            ..section(ChatRight::Read, &many)
        };
        assert_eq!(count(all), many.len());
        // What the user gave is bounded.
        assert_eq!(count(section(ChatRight::Read, &many)), MAX_GRANTS);
    }

    #[test]
    fn the_right_of_the_chat_itself_decides_and_then_the_one_that_asks() {
        let mut inner = Inner::default();
        let seen = seen_as("k", "a");
        let right = |inner: &Inner| inner.writing("p", 3, 7, &seen).map(|g| g.right);
        assert_eq!(right(&inner), None);
        inner.sections.insert(
            "p".into(),
            vec![section(ChatRight::Send, &["a"]), section(ChatRight::Ask, &["a"])],
        );
        inner.spread("p", "k", |_| Some("A".into()));
        assert_eq!(right(&inner), Some(ChatRight::Ask));
        inner.grants.get_mut("p").unwrap().push(grant("a", ChatRight::Send));
        assert_eq!(right(&inner), Some(ChatRight::Send));
        // Reading is no right to write, and no chat has an empty name.
        inner.end_access("p");
        inner.grants.insert("p".into(), vec![grant("a", ChatRight::Read)]);
        assert_eq!(right(&inner), None);
        assert!(inner.writing("p", 3, 7, "").is_none());
    }

    #[test]
    fn a_chat_revoked_is_left_out_of_its_section() {
        let (mut chats, mut off) = (set(&["a", "b"]), set(&[]));
        assert!(leave_out(&mut chats, &mut off, |c| c == "a"));
        assert_eq!((&chats, &off), (&set(&["b"]), &set(&["a"])));
        assert!(!leave_out(&mut chats, &mut off, |c| c == "a"));
    }

    #[test]
    fn a_plugin_nothing_leaves_has_all_chats_while_it_is_on() {
        let mut r = record();
        r.permissions = vec![Permission::ReadChats, Permission::Drafts];
        let all = |r: &Record, on: bool| lasting_sections(r, on).iter().any(|s| s.section.is_all_chats());
        assert!(all(&r, true) && !all(&r, false));
        for out in [
            Permission::Tools,
            Permission::OpenLinks,
            Permission::SendMessages,
            Permission::AskAccess,
        ] {
            let mut open = r.clone();
            open.permissions.push(out);
            assert!(!all(&open, true), "{out:?}");
        }
        // What the user gave stays as it is.
        r.sections = vec![GrantedSection {
            section: section_ref(),
            title: "Project".into(),
            owner: "o".into(),
            right: ChatRight::Read,
            chats: set(&["a"]),
            off: set(&[]),
        }];
        assert_eq!(lasting_sections(&r, true).len(), 2);
    }

    #[test]
    fn all_chats_are_every_chat_and_need_no_folders() {
        let known = known(&["d1", "org/g1"], None);
        assert_eq!(chats_of(&known, &SectionRef::all_chats()), Some(set(&["d1", "org/g1"])));
        assert!(unknown(&known, &section_ref()) && !unknown(&known, &SectionRef::all_chats()));
        assert_eq!(chats_of(&known, &section_ref()), None);
    }

    #[test]
    fn chats_come_to_all_chats_at_once_and_wait_for_a_folder() {
        let mut all = Section {
            section: SectionRef::all_chats(),
            ..section(ChatRight::Read, &["a"])
        };
        assert!(admit(&mut all, set(&["a", "b"])));
        assert_eq!((&all.chats, &all.pending), (&set(&["a", "b"]), &set(&[])));
        assert!(!admit(&mut all, set(&["a", "b"])));
        assert!(admit(&mut all, set(&["b"])));
        assert_eq!(all.chats, set(&["b"]));
        let mut folder = section(ChatRight::Read, &["a"]);
        assert!(admit(&mut folder, set(&["a", "b"])));
        assert_eq!((&folder.chats, &folder.pending), (&set(&["a"]), &set(&["b"])));
    }
}
