//! Scheduled messages ("Send later", as in Slack): Telemost keeps them and sends each at its time,
//! with Mostik closed too. Here are what the chats have scheduled, kept as Telemost last told, and
//! the actions on them. Nothing waits in Mostik: an action goes to Telemost or fails.
//!
//! Answers come in any order: each request and each change of a chat takes the next revision, and
//! an answer applies only when nothing of its chat changed since it was asked for and no later
//! answer has applied ([`Scheduled::fresh`]). A change made here shows at once and the chat is
//! asked again.

use std::collections::{BTreeSet, HashMap, HashSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::scheduled::{self as sched, BadTime, Day, LocalClock, ScheduledHint, ScheduledId, ScheduledMessage};
use mostik_core::*;
use mostik_ipc::cmd::{self, TextSend};

use crate::app::Ctx;
use crate::app::drafts::{self, Draft, DraftKey};
use crate::bridge;
use crate::i18n::tr;

use super::messages::{named_text, with_mention_ids};
use super::{Picks, Slash, report};

/// The chats seen with scheduled messages, kept between runs: Telemost lists them only chat by chat,
/// so "Scheduled" asks these first.
pub(super) const KNOWN_KEY: &str = "mostik.scheduled_chats";

/// How many chats "Scheduled" asks at most when looking for the ones it does not know of.
const LOOK_AT_MOST: usize = 200;

/// What Telemost has scheduled, as far as Mostik knows.
#[derive(Default)]
pub struct Scheduled {
    /// How many each chat has scheduled, for the line above its field.
    pub hints: HashMap<ChatId, ScheduledHint>,
    /// The messages of the chats "Scheduled" has asked for, by the time they go.
    pub lists: HashMap<ChatId, Vec<ScheduledMessage>>,
    /// The chats seen with scheduled messages (see [`KNOWN_KEY`]).
    pub known: BTreeSet<ChatId>,
    /// Whether the organization has scheduling: `None` until the connection has told.
    pub enabled: Option<bool>,
    /// "Scheduled" is open: a chat found with messages gets its list asked for as well.
    pub listing: bool,
    /// The lists on their way, and the ones that could not be read, with why.
    pub loading: HashSet<ChatId>,
    pub load_failed: HashMap<ChatId, String>,
    /// The messages an action is on its way for: their buttons wait.
    pub busy: HashSet<ScheduledId>,
    /// The chats whose field is being scheduled: it is neither sent nor scheduled again meanwhile.
    pub pending: HashSet<ChatId>,
    /// Those of [`Self::pending`] whose field is not being scheduled but sent, once it is known
    /// what became of its earlier attempt (see [`send_field`]).
    pub checking: HashSet<ChatId>,
    /// The text of the attempt of a [`Self::pending`] field, if word of its being sent has come
    /// before the answer ([`settle`]).
    pub told: HashMap<ChatId, String>,
    /// The number of the text editor opened last: an answer for an earlier one does not close it.
    pub editor: u64,
    /// How many the user has in all chats, as Telemost last said.
    pub total: Option<u32>,
    /// The chats that have told how many they have since [`Self::total`] last changed or Mostik connected:
    /// a look for the missing ones does not ask them again.
    looked: HashSet<ChatId>,
    /// A look through the other chats is under way: one at a time.
    looking: bool,
    /// Which account's data this is: answers asked for under an earlier one are dropped.
    pub session: u64,
    rev: u64,
    revs: HashMap<ChatId, Revs>,
}

/// The revisions of a chat: of its last change made here, and of the requests of its list and of
/// its hint whose answers applied last. The two are apart: a hint asked later, with the same count,
/// does not make a list with a new time stale.
#[derive(Default, Clone, Copy)]
struct Revs {
    changed: u64,
    list: u64,
    hint: u64,
}

/// Which answer a revision is checked for.
#[derive(Clone, Copy)]
enum Asked {
    List,
    Hint,
}

/// How many messages `list` has, and whether one of them was not sent at its time: what a hint tells of it.
fn tally(list: &[ScheduledMessage]) -> (u32, bool) {
    (list.len() as u32, list.iter().any(|m| m.failed))
}

impl Scheduled {
    /// Whether "Send later" shows: only once the connection has said the organization has it.
    fn offers(&self) -> bool {
        self.enabled == Some(true)
    }

    /// Adds the chats kept for the account: read only once whose account it is is known.
    fn take_known(&mut self) {
        let kept = crate::storage::load::<Vec<ChatId>>(KNOWN_KEY).unwrap_or_default();
        self.known.extend(kept);
    }

    /// Nothing of the account stays; answers on their way for it are dropped.
    pub fn reset(&mut self) {
        *self = Self {
            session: self.session + 1,
            ..Self::default()
        };
    }

    /// The revision a request for a chat starts with.
    fn ask(&mut self) -> u64 {
        self.rev += 1;
        self.rev
    }

    /// Something of `chat` changed here: the answers of requests made before do not apply.
    fn touch(&mut self, chat: &ChatId) {
        self.rev += 1;
        self.revs.entry(chat.clone()).or_default().changed = self.rev;
    }

    /// Whether the answer of a request of `chat` made at revision `asked` applies; if so, it is
    /// the latest of its kind that has.
    fn fresh(&mut self, chat: &ChatId, asked: u64, kind: Asked) -> bool {
        let revs = self.revs.entry(chat.clone()).or_default();
        let applied = match kind {
            Asked::List => &mut revs.list,
            Asked::Hint => &mut revs.hint,
        };
        if asked < revs.changed || asked < *applied {
            return false;
        }
        *applied = asked;
        true
    }

    /// A list of `chat` asked for after `asked` has applied: it knows better than a hint of then.
    fn listed_since(&self, chat: &ChatId, asked: u64) -> bool {
        self.lists.contains_key(chat) && self.revs.get(chat).is_some_and(|r| r.list > asked)
    }

    /// An action on message `id` starts, unless one is on its way: one change of a message at a
    /// time, or a later one could be undone by an earlier still going.
    fn begin(&mut self, m: &ScheduledMessage) -> bool {
        // Nor while the field of its chat, which it may be of, is being sent.
        !self.checking.contains(&m.chat_id) && self.busy.insert(m.id.clone())
    }

    /// The message `id` of `chat`, as the lists have it now.
    pub fn message(&self, chat: &ChatId, id: &ScheduledId) -> Option<ScheduledMessage> {
        self.lists.get(chat)?.iter().find(|m| &m.id == id).cloned()
    }

    /// A text editor opens: its number.
    pub fn open_editor(&mut self) -> u64 {
        self.editor += 1;
        self.editor
    }

    /// Keeps what is known of `chat`: `count` scheduled there.
    fn saw(&mut self, chat: &ChatId, count: u32) {
        let changed = if count > 0 {
            self.known.insert(chat.clone())
        } else {
            self.known.remove(chat)
        };
        if changed {
            crate::storage::save(KNOWN_KEY, &self.known.iter().collect::<Vec<_>>());
        }
    }

    fn hint_of(&mut self, chat: &ChatId) -> &mut ScheduledHint {
        self.hints.entry(chat.clone()).or_insert(ScheduledHint {
            enabled: true,
            ..ScheduledHint::default()
        })
    }

    /// The count and the failure mark follow the list, which is dropped when empty.
    fn counted(&mut self, chat: &ChatId) {
        let Some(list) = self.lists.get(chat) else {
            return;
        };
        let (count, failed) = tally(list);
        let hint = self.hint_of(chat);
        (hint.count, hint.failed) = (count, failed);
        if count == 0 {
            self.lists.remove(chat);
        }
        self.saw(chat, count);
    }

    /// The hint of `chat` asked for at `asked` came. Returns whether its list is to be asked for:
    /// "Scheduled" is open and does not have it, or has another count.
    fn apply_hint(&mut self, chat: &ChatId, asked: u64, hint: ScheduledHint) -> bool {
        if !self.fresh(chat, asked, Asked::Hint) {
            return false;
        }
        if !hint.enabled {
            self.turn_off();
            return false;
        }
        self.enabled = Some(true);
        if hint.total.is_some() && hint.total != self.total {
            self.total = hint.total;
            self.looked.clear();
        }
        self.looked.insert(chat.clone());
        if self.listed_since(chat, asked) {
            self.hints.insert(chat.clone(), hint);
            self.counted(chat);
            return false;
        }
        self.saw(chat, hint.count);
        self.hints.insert(chat.clone(), hint);
        if hint.count == 0 {
            self.lists.remove(chat);
            return false;
        }
        // A list on its way, most often asked for because of the same change, is checked against this count.
        !self.loading.contains(chat) && self.behind(chat)
    }

    /// The list of `chat` is not what its hint tells, or is not there while "Scheduled" is open.
    fn behind(&self, chat: &ChatId) -> bool {
        let told = self.hints.get(chat).map(|h| (h.count, h.failed));
        match self.lists.get(chat) {
            Some(list) => told.is_some_and(|told| told != tally(list)),
            None => self.listing && told.is_some_and(|(count, _)| count > 0),
        }
    }

    /// The list of `chat` asked for at `asked` came. Returns whether to ask again: a count asked for after it
    /// ([`Self::apply_hint`]) is another. It stays till a list agrees, or till the one asked for after it comes.
    fn apply_list(&mut self, chat: &ChatId, asked: u64, list: Vec<ScheduledMessage>) -> bool {
        self.loading.remove(chat);
        self.load_failed.remove(chat);
        if !self.fresh(chat, asked, Asked::List) {
            return false;
        }
        let empty = list.is_empty();
        self.lists.insert(chat.clone(), list);
        if self.told_since(chat, asked) && self.behind(chat) {
            if empty {
                self.lists.remove(chat);
            }
            return true;
        }
        self.counted(chat);
        false
    }

    /// The hint of `chat` is of a request made after `asked`.
    fn told_since(&self, chat: &ChatId, asked: u64) -> bool {
        self.revs.get(chat).is_some_and(|r| r.hint > asked)
    }

    /// The list of `chat` asked for at `asked` did not come; it does not matter when one asked for later did. Returns
    /// whether to ask again: a hint that came meanwhile did not, for this one was on its way.
    fn list_failed(&mut self, chat: &ChatId, asked: u64, why: String) -> bool {
        self.loading.remove(chat);
        // Not `listed_since`: a later answer may have been that there are none.
        if self.revs.get(chat).is_none_or(|r| r.list < asked) {
            self.load_failed.insert(chat.clone(), why);
        }
        self.told_since(chat, asked) && self.behind(chat)
    }

    /// Telemost has message `m` now, new or changed: the list shows it once, at its time.
    fn apply_item(&mut self, m: ScheduledMessage) {
        let chat = m.chat_id.clone();
        self.touch(&chat);
        match self.lists.get_mut(&chat) {
            Some(list) => {
                list.retain(|x| x.id != m.id);
                list.push(m);
                list.sort_by_key(|m| m.send_at);
                self.counted(&chat);
            }
            // Its count comes with the hint asked for next: one more may count it twice.
            None => self.saw(&chat, 1),
        }
    }

    /// Message `id` of `chat` went or was deleted.
    fn apply_gone(&mut self, chat: &ChatId, id: &ScheduledId) {
        self.touch(chat);
        self.busy.remove(id);
        if let Some(list) = self.lists.get_mut(chat) {
            list.retain(|m| &m.id != id);
            self.counted(chat);
        } else if let Some(hint) = self.hints.get_mut(chat) {
            hint.count = hint.count.saturating_sub(1);
            let count = hint.count;
            self.saw(chat, count);
        }
    }

    /// The user is no longer in `chat`.
    pub fn forget_chat(&mut self, chat: &ChatId) {
        self.touch(chat);
        self.pending.remove(chat);
        self.checking.remove(chat);
        self.told.remove(chat);
        self.hints.remove(chat);
        self.lists.remove(chat);
        self.loading.remove(chat);
        self.load_failed.remove(chat);
        self.saw(chat, 0);
    }

    fn turn_off(&mut self) {
        self.enabled = Some(false);
        self.hints.clear();
        self.lists.clear();
        self.loading.clear();
        self.load_failed.clear();
    }

    /// The messages of all the lists asked for, by the time they go.
    pub fn all(&self) -> Vec<&ScheduledMessage> {
        let mut all: Vec<&ScheduledMessage> = self.lists.values().flatten().collect();
        all.sort_by_key(|m| m.send_at);
        all
    }

    /// How many messages the chats asked about have: fewer than [`Self::total`] means some chats
    /// are not known.
    fn found(&self) -> u32 {
        self.hints.values().map(|h| h.count).sum()
    }

    /// The chats of `others`, with their last times, a look asks: the latest first, [`LOOK_AT_MOST`] of
    /// them, less those that have told.
    fn to_look(&self, mut others: Vec<(Timestamp, ChatId)>) -> Vec<ChatId> {
        others.sort_by(|a, b| b.cmp(a));
        let latest = others.into_iter().map(|(_, id)| id).take(LOOK_AT_MOST);
        latest.filter(|id| !self.looked.contains(id)).collect()
    }

    /// Whether a look may start: none is under way.
    fn start_look(&mut self) -> bool {
        !std::mem::replace(&mut self.looking, true)
    }

    /// Whether the look goes on: `more` chats are left, "Scheduled" is open and Telemost counts more than
    /// the chats asked about have. If not, it is over.
    fn look_on(&mut self, more: bool) -> bool {
        self.looking = more && self.listing && self.total.is_some_and(|total| self.found() < total);
        self.looking
    }
}

/// "Send later" is offered: in the app, once the connection has told it is on. A view follows it.
pub fn offered(c: Ctx) -> bool {
    c.live && c.scheduled.with(Scheduled::offers)
}

/// [`offered`], for an action: not followed.
fn on(c: Ctx) -> bool {
    c.live && c.scheduled.with_untracked(|s| s.enabled != Some(false))
}

/// The account of `session` is still the page's.
fn same(c: Ctx, session: u64) -> bool {
    c.scheduled
        .try_with_untracked(|s| s.session == session)
        .unwrap_or(false)
}

/// Applies `change` to the state of the account of `session`, if it is still the page's.
fn apply<T>(c: Ctx, session: u64, change: impl FnOnce(&mut Scheduled) -> T) -> Option<T> {
    c.scheduled
        .try_update(|s| (s.session == session).then(|| change(s)))
        .flatten()
}

/// The connection is ready, first or again: whether scheduling is on, and what changed meanwhile
/// in the chats known (a message may have gone while Mostik was offline).
pub fn refresh(c: Ctx) {
    let Some(session) = c.scheduled.try_update(|s| {
        s.take_known();
        s.looked.clear();
        s.session
    }) else {
        return;
    };
    if !c.live {
        return;
    }
    spawn_local(async move {
        match bridge::scheduling_enabled().await {
            Ok(false) => {
                apply(c, session, Scheduled::turn_off);
            }
            Ok(true) => {
                apply(c, session, |s| s.enabled = Some(true));
                let mut chats = c
                    .scheduled
                    .with_untracked(|s| s.known.iter().chain(s.lists.keys()).cloned().collect::<BTreeSet<_>>());
                chats.insert(c.current.get_untracked());
                for chat in chats.into_iter().filter(|chat| !chat.0.is_empty()) {
                    if same(c, session) {
                        changed(c, chat);
                    }
                }
            }
            Err(e) => leptos::logging::warn!("scheduling: {e}"),
        }
    });
}

/// Asks Telemost how many messages `chat` has scheduled, and its list when "Scheduled" wants it.
/// Nothing for another account than that of `session`.
async fn fetch_hint(c: Ctx, session: u64, chat: ChatId) {
    let Some(asked) = apply(c, session, Scheduled::ask) else {
        return;
    };
    match bridge::scheduled_summary(&chat).await {
        Ok(hint) => {
            if apply(c, session, |s| s.apply_hint(&chat, asked, hint)) == Some(true) {
                fetch_list(c, session, chat).await;
            }
        }
        // Only the line above the field misses it.
        Err(e) => leptos::logging::warn!("scheduled messages of {}: {e}", chat.0),
    }
}

/// Asks Telemost for the messages scheduled in `chat`, for the account of `session`.
async fn fetch_list(c: Ctx, session: u64, chat: ChatId) {
    let mut again = true;
    while again {
        let Some(asked) = apply(c, session, |s| {
            s.loading.insert(chat.clone());
            s.ask()
        }) else {
            return;
        };
        again = match bridge::scheduled_list(&chat).await {
            Ok(list) => {
                if same(c, session) {
                    settle_all(c, &list);
                }
                apply(c, session, |s| s.apply_list(&chat, asked, list)) == Some(true)
            }
            Err(e) => {
                let off = e == cmd::SCHEDULING_OFF;
                apply(c, session, |s| match off {
                    true => {
                        s.turn_off();
                        false
                    }
                    false => s.list_failed(&chat, asked, in_own_words(&e)),
                }) == Some(true)
            }
        };
    }
}

fn session(c: Ctx) -> u64 {
    c.scheduled.with_untracked(|s| s.session)
}

pub fn load_hint(c: Ctx, chat: ChatId) {
    if on(c) && !chat.0.is_empty() {
        spawn_local(fetch_hint(c, session(c), chat));
    }
}

pub fn load_list(c: Ctx, chat: ChatId) {
    if on(c) {
        spawn_local(fetch_list(c, session(c), chat));
    }
}

/// "Scheduled" opens: the lists of every chat known to have some and of the open one, then, while
/// Telemost counts more than those have, the other chats, the latest first, a few at a time. Those that
/// have told are not asked again at each opening ([`Scheduled::looked`]).
pub fn open_list(c: Ctx) {
    c.scheduled.update(|s| s.listing = true);
    if !on(c) {
        return;
    }
    let mut chats = c.scheduled.with_untracked(|s| s.known.clone());
    let current = c.current.get_untracked();
    if !current.0.is_empty() {
        chats.insert(current.clone());
    }
    let session = c.scheduled.with_untracked(|s| s.session);
    spawn_local(async move {
        for chat in &chats {
            fetch_list(c, session, chat.clone()).await;
        }
        // The hint tells the user's total.
        if let Some(chat) = chats.first() {
            fetch_hint(c, session, chat.clone()).await;
        }
        if apply(c, session, Scheduled::start_look) != Some(true) {
            return;
        }
        let others: Vec<(Timestamp, ChatId)> = c.snap.with_untracked(|s| {
            s.chats
                .iter()
                .filter(|ch| !chats.contains(&ch.id) && ch.can_post(false))
                .map(|ch| (ch.last_ts, ch.id.clone()))
                .collect()
        });
        let mut others = apply(c, session, |s| s.to_look(others)).unwrap_or_default().into_iter();
        loop {
            let batch: Vec<ChatId> = others.by_ref().take(4).collect();
            if apply(c, session, |s| s.look_on(!batch.is_empty())) != Some(true) {
                break;
            }
            let [a, b, d, e] = std::array::from_fn(|i| batch.get(i).cloned());
            let hint = |chat: Option<ChatId>| async move {
                if let Some(chat) = chat {
                    fetch_hint(c, session, chat).await;
                }
            };
            futures_util::future::join4(hint(a), hint(b), hint(d), hint(e)).await;
        }
    });
}

pub fn close_list(c: Ctx) {
    c.scheduled.try_update(|s| s.listing = false);
}

/// Telemost says the scheduled messages of `chat` have changed: here, on the web or by sending.
pub fn changed(c: Ctx, chat: ChatId) {
    if c.scheduled.with_untracked(|s| s.listing || s.lists.contains_key(&chat)) {
        load_list(c, chat.clone());
    }
    load_hint(c, chat);
}

/// The user is no longer in `chat`.
pub fn forget_chat(c: Ctx, chat: &ChatId) {
    c.scheduled.try_update(|s| s.forget_chat(chat));
}

/// The account's data goes (a sign-out, another account): nothing of it stays, the dialogs close.
pub fn forget_account(c: Ctx) {
    c.scheduled.update(Scheduled::reset);
    c.schedule_pick.set(None);
    c.scheduled_edit.set(None);
    c.scheduled_delete.set(None);
}

/// A failure of the scheduling commands in the words of the interface.
fn in_own_words(why: &str) -> String {
    let t = tr();
    let limit = |n: &str| Some(n.to_owned()).filter(|n| !n.is_empty());
    if why == cmd::SCHEDULING_OFF {
        t.scheduling_off.to_owned()
    } else if why == cmd::SCHEDULE_TOO_LONG {
        t.schedule_too_long.to_owned()
    } else if why == cmd::SCHEDULED_GONE {
        t.scheduled_gone.to_owned()
    } else if why.starts_with(cmd::SCHEDULE_UNCERTAIN) {
        t.schedule_uncertain.to_owned()
    } else if why == cmd::SCHEDULED_TEXT_KEPT {
        t.scheduled_text_kept.to_owned()
    } else if why == cmd::SCHEDULE_CHANGED {
        t.schedule_changed.to_owned()
    } else if why == cmd::SCHEDULE_MAYBE_SENT {
        t.schedule_maybe_sent.to_owned()
    } else if why == cmd::SCHEDULE_OTHER_ACCOUNT {
        t.schedule_other_account.to_owned()
    } else if let Some(n) = why.strip_prefix(cmd::SCHEDULED_CHAT_FULL) {
        t.scheduled_chat_full(limit(n).as_deref())
    } else if let Some(n) = why.strip_prefix(cmd::SCHEDULED_USER_FULL) {
        t.scheduled_user_full(limit(n).as_deref())
    } else {
        super::in_own_words(why)
    }
}

/// [`failed`] of a field with an attempt kept, `draft`. One changed since says what to do: Telemost has the
/// message as it was.
fn attempt_failed(c: Ctx, what: &str, why: &str, draft: &Draft) {
    if why == cmd::SCHEDULE_CHANGED && draft.schedule_was.is_some() {
        return report(c, tr().earlier_scheduled.to_owned());
    }
    failed(c, what, why);
}

fn failed(c: Ctx, what: &str, why: &str) {
    if why == cmd::SCHEDULING_OFF {
        c.scheduled.update(Scheduled::turn_off);
    }
    // A limit, or what became of an earlier attempt, says all by itself.
    if why.starts_with(cmd::SCHEDULED_CHAT_FULL)
        || why.starts_with(cmd::SCHEDULED_USER_FULL)
        || why.starts_with(cmd::SCHEDULE_UNCERTAIN)
        || why == cmd::SCHEDULE_CHANGED
        || why == cmd::SCHEDULE_MAYBE_SENT
    {
        return report(c, in_own_words(why));
    }
    report(c, format!("{what}: {}", in_own_words(why)));
}

/// The text of the field of `chat`, as it would be sent, or why it cannot be scheduled. Only the
/// chat's own field schedules: the web client does not schedule in threads.
fn field_text(c: Ctx, chat: &ChatId, draft: &Draft) -> Result<String, String> {
    // A voice message kept in the field is sent as a file is, not scheduled.
    if super::has_attachments(c, chat, None)
        || c.pending_voice
            .with_untracked(|all| all.contains_key(&DraftKey::Chat(chat.clone())))
    {
        return Err(tr().schedule_no_files.to_owned());
    }
    // A send of this text went without an answer: it may be in the chat already.
    if draft.same_retry().is_some() {
        return Err(tr().schedule_unconfirmed.to_owned());
    }
    let typed = draft.text.trim();
    // A plugin command runs now or not at all; a `/word` that is no command goes as text, as on Send.
    let text = match super::slash(typed) {
        Slash::Command(name, _) => {
            let command = c.plugins.with_untracked(|p| {
                !c.plugins_known.get_untracked()
                    || p.changed_outside
                    || p.problem.is_some()
                    || p.command_plugin(name).is_some()
            });
            if command {
                return Err(tr().schedule_no_commands.to_owned());
            }
            typed.to_owned()
        }
        Slash::Escaped(_) | Slash::Text => typed.to_owned(),
    };
    let text = with_mention_ids(c, &unescaped(c, &text), &draft.picked);
    if split::utf16_len(&text) > split::MESSAGE_LIMIT {
        return Err(tr().schedule_too_long.to_owned());
    }
    Ok(text)
}

/// `typed` without the second `/` that keeps it from being a command.
fn unescaped(c: Ctx, typed: &str) -> String {
    match super::slash(typed) {
        Slash::Escaped(rest) if super::slash_escapes(c, typed) => rest.to_owned(),
        _ => typed.to_owned(),
    }
}

/// The text of `draft` as Telemost got it when it was scheduled.
fn sent_text(c: Ctx, draft: &Draft) -> String {
    with_mention_ids(c, &unescaped(c, draft.text.trim()), &draft.picked)
}

/// What scheduling the field of `chat` for `at` asks for, with the draft it is of; `None` with
/// nothing to schedule. The field keeps it until Telemost has taken it. The attempt keeps one
/// payload id while its text stays the same, in the draft, so that a retry looks for it first,
/// after a restart of Mostik too.
fn field_args(
    c: Ctx,
    chat: &ChatId,
    at: Timestamp,
    now: Timestamp,
) -> Result<Option<(cmd::ScheduleArgs, Draft)>, String> {
    let key = DraftKey::Chat(chat.clone());
    let draft = drafts::get(c, &key);
    if !draft.has_text() {
        return Ok(None);
    }
    if at <= now {
        return Err(tr().time_past.to_owned());
    }
    let text = field_text(c, chat, &draft)?;
    let args = cmd::ScheduleArgs {
        owner: me(c),
        send: draft.schedule_retry.clone(),
        chat_id: chat.clone(),
        text,
        send_at: at,
        reply: draft.reply.as_ref().map(|r| bridge::ReplyRef {
            ts: r.msg.ts,
            quote: r.quote.clone(),
        }),
        options: allowed(c, chat, draft.options),
        // A draft of before the time was kept: as if it had gone by.
        taken_for: draft.schedule_retry.as_ref().map(|_| draft.schedule_at.unwrap_or(0)),
        changed: draft.schedule_was.is_some(),
    };
    Ok(Some((args, draft)))
}

/// `options` as the user may still use them in `chat`: permissions may have changed since they were set.
fn allowed(c: Ctx, chat: &ChatId, mut options: bridge::SendOptions) -> bridge::SendOptions {
    c.snap.with_untracked(|s| {
        options.silent &= s.can_send_silent(chat);
        options.important &= s.chat(chat).is_some_and(|ch| ch.can_mark_important());
    });
    options
}

/// Whether the field still has what was scheduled from it (`asked`): its text, reply, switches
/// and mentions; where the caret is does not count.
fn unchanged(now: &Draft, asked: &Draft) -> bool {
    let bare = |d: &Draft| Draft {
        caret: None,
        // Whether an earlier send of another text came is not of this one.
        retry: None,
        ..d.clone()
    };
    bare(now) == bare(asked)
}

/// Whether the field of `chat` is being scheduled: Send and "Send later" wait. A view follows it.
pub fn pending(c: Ctx, chat: &ChatId) -> bool {
    c.scheduled.with(|s| s.pending.contains(chat))
}

/// Whether the field of `chat` waits for [`send_field`]. A view follows it.
pub fn checking(c: Ctx, chat: &ChatId) -> bool {
    c.scheduled.with(|s| s.checking.contains(chat))
}

/// The field of `chat` goes now, by `send`, told whether its text goes with it. A text that has
/// gone to be scheduled with no word of what became of it (`schedule_retry`) would come twice, now
/// and at its time, if Telemost has it: it is looked for first, and one found Telemost sends itself.
/// When that cannot be told, or it may have been sent, nothing goes: the text stays in the field
/// and the user is told.
pub fn send_field(c: Ctx, chat: ChatId, send: impl FnOnce(bool) + 'static) {
    let key = DraftKey::Chat(chat.clone());
    let asked = drafts::get(c, &key);
    let Some(attempt) = asked.schedule_retry.clone().filter(|_| c.live) else {
        return send(true);
    };
    let payload_id = attempt.payload(0);
    // Nor while "Scheduled" moves, sends or deletes it.
    let taken = |s: &Scheduled| {
        let listed = s.lists.get(&chat).into_iter().flatten();
        s.pending.contains(&chat)
            || listed
                .filter(|m| m.payload_id.as_ref() == Some(&payload_id))
                .any(|m| s.busy.contains(&m.id))
    };
    if c.scheduled.with_untracked(taken) {
        return;
    }
    let args = cmd::AttemptArgs {
        owner: me(c),
        chat_id: chat.clone(),
        payload_id,
        text: sent_text(c, &asked),
        options: allowed(c, &chat, asked.options),
        // An attempt kept without its time: as if it had gone by.
        first_at: asked.schedule_at.unwrap_or(0),
        changed: asked.schedule_was.is_some(),
    };
    // The app may quit before the answer, with the text sent: not found the next time, it is then
    // not taken for one Telemost never had.
    let was = asked.schedule_at;
    let schedule_at = Some(0);
    let asked = Draft { schedule_at, ..asked };
    drafts::put(c, &key, asked.clone());
    let files = files_of(c, &chat);
    let session = session(c);
    // It may be Telemost that sends it. One changed since is not sent before the attempt is known not to be there
    // (`send`): till then the user stays where they read.
    if asked.schedule_was.is_none() {
        super::messages::sent_aside(c, &chat, None);
    }
    c.scheduled.update(|s| {
        s.pending.insert(chat.clone());
        s.checking.insert(chat.clone());
    });
    spawn_local(async move {
        let result = bridge::send_attempt_now(args).await;
        let open = apply(c, session, |s| {
            s.pending.remove(&chat);
            (s.checking.remove(&chat), s.told.remove(&chat))
        });
        // Not when the user has left the chat meanwhile.
        if let Some((true, echo)) = open {
            let sent = SentField {
                draft: asked,
                was,
                files,
            };
            attempt_told(c, &chat, &sent, echo, result, send);
        }
    });
}

/// The files the field of `chat` has.
fn files_of(c: Ctx, chat: &ChatId) -> Vec<String> {
    c.pending_files.with_untracked(|all| {
        let files = all.get(&(chat.clone(), None));
        files.into_iter().flatten().map(|f| f.path.clone()).collect()
    })
}

/// The field as [`send_field`] was asked to send it.
struct SentField {
    /// Its draft, kept as if the time of the attempt had gone by.
    draft: Draft,
    /// The time the attempt was for.
    was: Option<Timestamp>,
    files: Vec<String>,
}

/// What became of the attempt of the field of `chat` is known: by the answer, or by word of it that
/// came earlier, with its text (`echo`).
fn attempt_told(
    c: Ctx,
    chat: &ChatId,
    asked: &SentField,
    echo: Option<String>,
    result: Result<cmd::AttemptNow, String>,
    send: impl FnOnce(bool),
) {
    let key = DraftKey::Chat(chat.clone());
    let SentField { draft, was, files } = asked;
    let same = unchanged(&drafts::get(c, &key), draft) && files_of(c, chat) == *files;
    let gone = match &result {
        Ok(cmd::AttemptNow::Sent(m)) => {
            c.scheduled.update(|s| s.apply_gone(chat, &m.id));
            changed(c, chat.clone());
            echo.or_else(|| Some(m.text.clone()))
        }
        _ => echo,
    };
    if let Some(text) = gone {
        // The files sent with the text go after it.
        if same && !files.is_empty() && draft.schedule_was.is_none() && sent_text(c, draft).trim() == text.trim() {
            send(false);
        } else if let Some(attempt) = &draft.schedule_retry {
            settle_told(c, chat, &attempt.payload(0), &text, draft);
        }
        return;
    }
    match result {
        Ok(cmd::AttemptNow::Sent(_)) => {}
        Ok(cmd::AttemptNow::Unsure(why)) => failed(c, tr().err_send_now, &why),
        Ok(cmd::AttemptNow::Missing) => {
            forget_attempt(c, &key, draft);
            // Changed meanwhile, it is not what the user has sent.
            if same {
                // Under the id of the attempt: sent early from another device with no echo here, it is
                // the same message to Telemost. Changed since, it is another one.
                let now = drafts::get(c, &key);
                let attempt = draft.schedule_retry.clone().filter(|_| draft.schedule_was.is_none());
                let retry = now.same_retry().cloned().or_else(|| {
                    let send = attempt?;
                    Some(drafts::TextRetry {
                        send,
                        parts: Default::default(),
                        before: None,
                    })
                });
                drafts::put(c, &key, Draft { retry, ..now });
                send(true)
            } else {
                report(c, tr().changed_not_sent.to_owned())
            }
        }
        Err(why) => {
            let now = drafts::get(c, &key);
            if why == cmd::SCHEDULE_CHANGED || why == cmd::SCHEDULE_MAYBE_SENT {
                forget_attempt(c, &key, draft);
            } else if now.schedule_retry == draft.schedule_retry {
                // Nothing was asked to be sent.
                let schedule_at = *was;
                drafts::put(c, &key, Draft { schedule_at, ..now });
            }
            attempt_failed(c, tr().err_send_now, &why, draft);
        }
    }
}

/// Schedules what the field of `chat` has for `at`, with its reply and switches. The field keeps
/// it until Telemost has taken it, and Send waits meanwhile; then it empties, unless it was
/// changed. On a failure the text stays where it is. Nothing is asked for blindly again: the
/// backend looks for an attempt not answered in the chat's list first.
pub fn schedule_field(c: Ctx, chat: ChatId, at: Timestamp) {
    if c.scheduled.with_untracked(|s| s.pending.contains(&chat)) {
        return;
    }
    let (mut args, mut asked) = match field_args(c, &chat, at, super::now_mcs()) {
        Ok(Some(taken)) => taken,
        Ok(None) => return,
        Err(why) => return report(c, why),
    };
    let send = args
        .send
        .get_or_insert_with(|| TextSend {
            id: format!("up-{:x}", super::random_u64()),
            part: 0,
        })
        .clone();
    let key = DraftKey::Chat(chat.clone());
    let payload_id = send.payload(0);
    let first_at = first_time(&asked, at);
    if asked.schedule_retry.as_ref() != Some(&send) || asked.schedule_at != first_at {
        asked.schedule_retry = Some(send);
        asked.schedule_at = first_at;
        drafts::put(c, &key, asked.clone());
    }
    let session = session(c);
    c.scheduled.update(|s| {
        s.pending.insert(chat.clone());
    });
    spawn_local(async move {
        let result = bridge::schedule_message(args).await;
        let Some(told) = apply(c, session, |s| {
            s.pending.remove(&chat);
            s.told.remove(&chat)
        }) else {
            return;
        };
        match (result, told) {
            // Sent from "Scheduled" meanwhile.
            (Err(_), Some(text)) => settle_told(c, &chat, &payload_id, &text, &asked),
            (Ok(m), _) => {
                if unchanged(&drafts::get(c, &key), &asked) {
                    drafts::drop_draft(c, &key);
                } else {
                    // Changed meanwhile, it is a message of its own.
                    forget_attempt(c, &key, &asked);
                }
                c.notice
                    .set(Some(tr().will_be_sent(&crate::time::when_ahead(m.send_at))));
                apply(c, session, |s| s.apply_item(m));
                changed(c, chat);
            }
            (Err(why), None) if why == cmd::SCHEDULE_NEVER_TAKEN => {
                let same = unchanged(&drafts::get(c, &key), &asked);
                forget_attempt(c, &key, &asked);
                if same {
                    schedule_field(c, chat, at);
                } else {
                    report(c, tr().changed_not_sent.to_owned());
                }
            }
            (Err(why), None) => {
                // The attempt is not to be found again, or was refused: the text is a new message.
                let refused = why.starts_with(cmd::SCHEDULED_CHAT_FULL) || why.starts_with(cmd::SCHEDULED_USER_FULL);
                if refused || why == cmd::SCHEDULE_CHANGED || why == cmd::SCHEDULE_MAYBE_SENT {
                    forget_attempt(c, &key, &asked);
                }
                attempt_failed(c, tr().err_schedule, &why, &asked);
            }
        }
    });
}

/// The earliest time the attempt of `draft` is for, once it goes for `at` too. An attempt kept
/// without its time gets none until what became of it is known: it counts as gone by.
fn first_time(draft: &Draft, at: Timestamp) -> Option<Timestamp> {
    match (&draft.schedule_retry, draft.schedule_at) {
        (None, _) => Some(at),
        // Changed since, it is only looked for, and goes at no other time.
        (Some(_), Some(was)) if draft.schedule_was.is_some() => Some(was),
        (Some(_), Some(was)) => Some(was.min(at)),
        (Some(_), None) => None,
    }
}

/// Telemost has the attempt with `payload_id` of the field of `chat`, with `text`: listed, moved,
/// sent now or at its time (its echo). If the field still has that message, it has gone where it was
/// meant to, and the draft goes, as a send confirmed late; with one changed since, there or in
/// "Scheduled", what the field has is a message of its own. A field being scheduled or sent
/// ([`send_field`]) settles with its answer.
pub fn settle(c: Ctx, chat: &ChatId, payload_id: &str, text: &str) {
    let key = DraftKey::Chat(chat.clone());
    let draft = drafts::get(c, &key);
    if draft
        .schedule_retry
        .as_ref()
        .is_none_or(|attempt| attempt.payload(0) != payload_id)
    {
        return;
    }
    if c.scheduled.with_untracked(|s| s.pending.contains(chat)) {
        c.scheduled.update(|s| _ = s.told.insert(chat.clone(), text.to_owned()));
        return;
    }
    if draft.schedule_was.is_none() && sent_text(c, &draft).trim() == text.trim() {
        drafts::drop_draft(c, &key);
    } else {
        forget_attempt(c, &key, &draft);
    }
}

/// [`settle`] for the field sent or scheduled as `asked`, once its answer is in. Changed since the attempt,
/// it has not gone: only the message as it was has, and the user is told so.
fn settle_told(c: Ctx, chat: &ChatId, payload_id: &str, text: &str, asked: &Draft) {
    settle(c, chat, payload_id, text);
    if asked.schedule_was.is_some() {
        report(c, tr().earlier_sent.to_owned());
    }
}

/// The message with `payload_id` of `chat` was deleted before its time: the field it is of, changed since,
/// goes as any other.
fn deleted(c: Ctx, chat: &ChatId, payload_id: &str) {
    let key = DraftKey::Chat(chat.clone());
    let draft = drafts::get(c, &key);
    if draft
        .schedule_retry
        .as_ref()
        .is_some_and(|attempt| attempt.payload(0) == payload_id)
    {
        forget_attempt(c, &key, &draft);
    }
}

/// [`settle`] for the messages Telemost lists or answers with. Not for a field being sent: listed,
/// its message has not gone yet. Nor for one changed since: it goes besides the message listed, and
/// the user is told so as they send it.
fn settle_all(c: Ctx, list: &[ScheduledMessage]) {
    for m in list {
        let waits = c.scheduled.with_untracked(|s| s.pending.contains(&m.chat_id));
        let Some(payload_id) = m.payload_id.as_ref().filter(|_| !waits) else {
            continue;
        };
        let key = DraftKey::Chat(m.chat_id.clone());
        let draft = drafts::get(c, &key);
        if draft.schedule_was.is_none() {
            settle(c, &m.chat_id, payload_id, &m.text);
        } else if draft
            .schedule_retry
            .as_ref()
            .is_some_and(|a| a.payload(0) == *payload_id)
            && draft.schedule_at.is_some_and(|at| m.send_at < at)
        {
            // Moved to an earlier time in "Scheduled": gone from the list after it, it may have been sent.
            let schedule_at = Some(m.send_at);
            drafts::put(c, &key, Draft { schedule_at, ..draft });
        }
    }
}

/// The field of `key` no longer looks for the attempt of `asked`, if it still does.
fn forget_attempt(c: Ctx, key: &DraftKey, asked: &Draft) {
    let mut now = drafts::get(c, key);
    if now.schedule_retry.is_some() && now.schedule_retry == asked.schedule_retry {
        now.forget_attempt();
        drafts::put(c, key, now);
    }
}

/// The account the page is of, as the scheduling commands check it.
fn me(c: Ctx) -> UserId {
    c.snap.with_untracked(|s| s.me.clone())
}

/// What an action on scheduled message `m` does.
enum Change {
    Move(Timestamp),
    SendNow,
    Delete,
}

fn act(c: Ctx, m: ScheduledMessage, change: Change) {
    if c.scheduled.with_untracked(|s| s.checking.contains(&m.chat_id)) {
        return report(c, tr().scheduled_busy.to_owned());
    }
    if !on(c) || !c.scheduled.try_update(|s| s.begin(&m)).unwrap_or(false) {
        return;
    }
    let session = session(c);
    let owner = me(c);
    spawn_local(async move {
        let (what, result) = match change {
            Change::Move(at) => (
                tr().err_reschedule,
                bridge::update_scheduled(&owner, &m, Some(at), None).await.map(|moved| {
                    c.notice
                        .set(Some(tr().will_be_sent(&crate::time::when_ahead(moved.send_at))));
                    if same(c, session) {
                        settle_all(c, std::slice::from_ref(&moved));
                    }
                    apply(c, session, |s| s.apply_item(moved));
                }),
            ),
            Change::SendNow => (
                tr().err_send_now,
                bridge::send_scheduled_now(&owner, &m).await.map(|()| {
                    if let Some(payload_id) = m.payload_id.as_ref().filter(|_| same(c, session)) {
                        settle(c, &m.chat_id, payload_id, &m.text);
                    }
                    apply(c, session, |s| s.apply_gone(&m.chat_id, &m.id));
                }),
            ),
            Change::Delete => (
                tr().err_delete_scheduled,
                bridge::delete_scheduled(&owner, &m).await.map(|()| {
                    if let Some(payload_id) = m.payload_id.as_ref().filter(|_| same(c, session)) {
                        deleted(c, &m.chat_id, payload_id);
                    }
                    apply(c, session, |s| s.apply_gone(&m.chat_id, &m.id));
                }),
            ),
        };
        if !same(c, session) {
            return;
        }
        apply(c, session, |s| s.busy.remove(&m.id));
        if let Err(why) = result {
            failed(c, what, &why);
        }
        // Sent or deleted meanwhile: the list as it is now shows that.
        changed(c, m.chat_id);
    });
}

/// Moves `m` to `at`.
pub fn reschedule(c: Ctx, m: ScheduledMessage, at: Timestamp) {
    act(c, m, Change::Move(at));
}

pub fn send_now(c: Ctx, m: ScheduledMessage) {
    act(c, m, Change::SendNow);
}

pub fn delete(c: Ctx, m: ScheduledMessage) {
    act(c, m, Change::Delete);
}

/// The text of `m` as the user edits it: `@<guid>` mentions as `@Name`.
pub fn editable_text(c: Ctx, m: &ScheduledMessage) -> String {
    named_text(c, &m.text).0
}

/// Gives `m` the text `edited` (as [`editable_text`] showed it) once Telemost has taken it; the
/// failure in the words of the interface otherwise.
pub async fn change_text(c: Ctx, m: ScheduledMessage, edited: String) -> Result<(), String> {
    let edited = edited.trim();
    let picked: Picks = named_text(c, &m.text).1;
    let text = with_mention_ids(c, edited, &picked);
    if split::utf16_len(&text) > split::MESSAGE_LIMIT {
        return Err(tr().schedule_too_long.to_owned());
    }
    if text == m.text {
        return Ok(());
    }
    // One change of a message at a time: an earlier save still going could write its text over this one.
    if !c.scheduled.try_update(|s| s.begin(&m)).unwrap_or(false) {
        return Err(tr().scheduled_busy.to_owned());
    }
    let session = session(c);
    let result = bridge::update_scheduled(&me(c), &m, None, Some(text)).await;
    apply(c, session, |s| s.busy.remove(&m.id));
    let changed = result.map_err(|why| in_own_words(&why))?;
    if same(c, session) {
        settle_all(c, std::slice::from_ref(&changed));
    }
    apply(c, session, |s| s.apply_item(changed));
    Ok(())
}

/// The local clock of the page, as JavaScript's `Date` keeps it.
pub struct JsClock;

impl LocalClock for JsClock {
    fn moment(&self, day: Day, (hour, minute): (u32, u32)) -> i64 {
        let d = js_sys::Date::new_with_year_month_day_hr_min(
            day.year.max(0) as u32,
            day.month as i32 - 1,
            day.day as i32,
            hour as i32,
            minute as i32,
        );
        d.get_time() as i64
    }

    fn read(&self, ms: i64) -> (Day, (u32, u32)) {
        let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64));
        (
            Day::new(d.get_full_year() as i32, d.get_month() + 1, d.get_date()),
            (d.get_hours(), d.get_minutes()),
        )
    }
}

/// Today in the local calendar.
pub fn today() -> Day {
    JsClock.read(js_sys::Date::now() as i64).0
}

/// The day and the hour and minute of `ts` in the local calendar.
pub fn local_day(ts: Timestamp) -> (Day, (u32, u32)) {
    JsClock.read((ts / 1000) as i64)
}

/// When to send for `day` at `at` of the local clock, checked against the clock now (see
/// [`sched::moment`]).
pub fn when(day: Day, at: (u32, u32)) -> Result<Timestamp, BadTime> {
    sched::moment(&JsClock, js_sys::Date::now() as i64, day, at).map(|ms| ms as Timestamp * 1000)
}

/// What the dialog says of a time that cannot be picked.
pub fn bad_time(why: BadTime) -> &'static str {
    match why {
        BadTime::Past => tr().time_past,
        BadTime::TooFar => tr().time_too_far,
        BadTime::Skipped => tr().time_skipped,
    }
}

/// The days of "Tomorrow at 9:00" and "Monday at 9:00" from today.
pub fn preset_days() -> [Day; 2] {
    let today = today();
    [sched::tomorrow(today), sched::next_monday(today)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str) -> ChatId {
        ChatId(id.into())
    }

    fn message(chat: &str, id: &str, send_at: Timestamp) -> ScheduledMessage {
        ScheduledMessage {
            id: ScheduledId(format!("\"{id}\"")),
            chat_id: ChatId(chat.into()),
            send_at,
            text: id.into(),
            important: false,
            silent: false,
            failed: false,
            reply: false,
            attachments: false,
            payload_id: None,
        }
    }

    fn hint(count: u32) -> ScheduledHint {
        ScheduledHint {
            enabled: true,
            count,
            ..ScheduledHint::default()
        }
    }

    fn texts(s: &Scheduled) -> Vec<String> {
        s.all().into_iter().map(|m| m.text.clone()).collect()
    }

    #[test]
    fn scheduled_lists_merge_by_time_and_chats_are_remembered_while_they_have_some() {
        let mut s = Scheduled::default();
        let (a, b) = (s.ask(), s.ask());
        s.apply_list(&chat("a"), a, vec![message("a", "a1", 30), message("a", "a2", 50)]);
        s.apply_list(&chat("b"), b, vec![message("b", "b1", 40)]);
        assert_eq!(texts(&s), ["a1", "b1", "a2"]);
        let kept = || {
            let mut fresh = Scheduled::default();
            fresh.take_known();
            fresh.known.into_iter().collect::<Vec<_>>()
        };
        assert_eq!(kept().len(), 2);
        let later = s.ask();
        s.apply_list(&chat("b"), later, vec![]);
        assert_eq!(kept(), [chat("a")]);
        assert_eq!(s.hints[&chat("b")].count, 0);
    }

    /// Telemost counts 5, the chats have 3 and a look finds no more, "c" refusing to tell: the next look asks
    /// only "c". All are asked again once the total changes, either way, and after a reconnection.
    #[test]
    fn a_look_asks_only_the_chats_that_have_not_told() {
        let c = crate::app::new_ctx(false, 1280.0, 0.0);
        let mut s = Scheduled::default();
        let tell = |s: &mut Scheduled, id: &str, count, total| {
            let asked = s.ask();
            let hint = ScheduledHint {
                total: Some(total),
                ..hint(count)
            };
            s.apply_hint(&chat(id), asked, hint);
        };
        let others = || vec![(1, chat("c")), (3, chat("a")), (2, chat("b"))];
        assert_eq!(s.to_look(others()), [chat("a"), chat("b"), chat("c")]);
        tell(&mut s, "a", 3, 5);
        tell(&mut s, "b", 0, 5);
        assert_eq!(s.to_look(others()), [chat("c")]);
        for total in [6, 4] {
            tell(&mut s, "a", 3, total);
            assert_eq!(s.to_look(others()), [chat("b"), chat("c")]);
            tell(&mut s, "b", 0, total);
        }
        // Past the first chats none is asked, also with all of them told.
        let many: Vec<_> = (0..LOOK_AT_MOST as u64 + 5)
            .map(|i| (i, chat(&format!("m{i}"))))
            .collect();
        s.looked.extend(s.to_look(many.clone()));
        assert!(s.to_look(many).is_empty());
        c.scheduled.set(s);
        refresh(c);
        assert_eq!(c.scheduled.with_untracked(|s| s.to_look(others()).len()), 3);
    }

    /// "Scheduled" closed and opened at once: the look under way goes on, and no other starts. One that has
    /// ended, with the page closed, nothing missing or no chats left, lets the next start.
    #[test]
    fn one_look_goes_at_a_time() {
        let mut s = Scheduled {
            listing: true,
            total: Some(2),
            ..Scheduled::default()
        };
        assert!(s.start_look());
        assert!(s.look_on(true));
        s.listing = false;
        s.listing = true;
        assert!(!s.start_look());
        assert!(s.look_on(true));
        s.listing = false;
        assert!(!s.look_on(true));
        s.listing = true;
        assert!(s.start_look());
        assert!(!s.look_on(false));
        assert!(s.start_look());
        let asked = s.ask();
        s.apply_hint(&chat("a"), asked, hint(2));
        assert!(!s.look_on(true));
        assert!(!s.looking);
    }

    /// A list asked for before a deletion here, or before a later list, does not bring back what
    /// is gone, nor hide what came; a hint of the past does not either.
    #[test]
    fn an_answer_of_an_earlier_request_does_not_apply() {
        let mut s = Scheduled::default();
        let first = s.ask();
        s.apply_list(&chat("a"), first, vec![message("a", "a1", 10), message("a", "a2", 20)]);
        let stale = s.ask();
        s.apply_gone(&chat("a"), &ScheduledId("\"a1\"".into()));
        assert_eq!(texts(&s), ["a2"]);
        s.apply_list(&chat("a"), stale, vec![message("a", "a1", 10), message("a", "a2", 20)]);
        assert_eq!(texts(&s), ["a2"]);
        assert_eq!(s.hints[&chat("a")].count, 1);

        let (older, newer) = (s.ask(), s.ask());
        s.apply_list(&chat("a"), newer, vec![message("a", "a2", 20), message("a", "a3", 30)]);
        s.apply_list(&chat("a"), older, vec![]);
        assert_eq!(texts(&s), ["a2", "a3"]);
        assert!(s.known.contains(&chat("a")));
        assert!(!s.apply_hint(&chat("a"), older, hint(0)));
        assert_eq!(s.hints[&chat("a")].count, 2);
    }

    /// The answer of a create may come after the list has it already: it shows once, and the count
    /// follows the list. Without a list the count is left to the hint asked for next.
    #[test]
    fn a_created_message_shows_once() {
        let mut s = Scheduled::default();
        let asked = s.ask();
        s.apply_list(&chat("a"), asked, vec![message("a", "a1", 10)]);
        s.apply_item(message("a", "a1", 10));
        s.apply_item(message("a", "a2", 5));
        assert_eq!(texts(&s), ["a2", "a1"]);
        assert_eq!(s.hints[&chat("a")].count, 2);
        // Moved: in its new place, still once.
        s.apply_item(message("a", "a2", 50));
        assert_eq!(texts(&s), ["a1", "a2"]);

        s.apply_item(message("b", "b1", 10));
        assert!(s.known.contains(&chat("b")) && !s.hints.contains_key(&chat("b")));
    }

    /// Sent now or deleted: the row goes at once, the count with it.
    #[test]
    fn a_message_sent_now_or_deleted_goes_at_once() {
        let mut s = Scheduled::default();
        let asked = s.ask();
        s.apply_list(&chat("a"), asked, vec![message("a", "a1", 10)]);
        s.busy.insert(ScheduledId("\"a1\"".into()));
        s.apply_gone(&chat("a"), &ScheduledId("\"a1\"".into()));
        assert!(s.all().is_empty() && s.busy.is_empty());
        assert_eq!(s.hints[&chat("a")].count, 0);
        assert!(!s.known.contains(&chat("a")));
        // Without a list, the count of the hint.
        let asked = s.ask();
        s.apply_hint(&chat("b"), asked, hint(2));
        s.apply_gone(&chat("b"), &ScheduledId("\"b1\"".into()));
        assert_eq!(s.hints[&chat("b")].count, 1);
    }

    /// A change asks for the list and its count at once: the count does not ask for the list again, and a
    /// request that failed says nothing once a later one has brought the list.
    #[test]
    fn a_list_on_its_way_is_not_asked_for_twice() {
        let mut s = Scheduled {
            listing: true,
            ..Scheduled::default()
        };
        s.loading.insert(chat("a"));
        let (first, asked) = (s.ask(), s.ask());
        assert!(!s.apply_hint(&chat("a"), asked, hint(1)));
        let second = s.ask();
        s.apply_list(&chat("a"), second, vec![message("a", "a1", 10)]);
        s.list_failed(&chat("a"), first, "offline".into());
        assert!(s.load_failed.is_empty() && s.loading.is_empty());
        let third = s.ask();
        s.list_failed(&chat("a"), third, "offline".into());
        assert_eq!(s.load_failed.len(), 1);
        // Nor once a later one said that there are none.
        let (fourth, fifth) = (s.ask(), s.ask());
        assert!(!s.apply_list(&chat("a"), fifth, vec![]));
        s.list_failed(&chat("a"), fourth, "offline".into());
        assert!(s.load_failed.is_empty());
    }

    /// One more scheduled on another device while the list is on its way: the count asked for after it tells of two,
    /// and the list is asked for again, once.
    #[test]
    fn a_list_older_than_the_count_is_asked_for_again() {
        let mut s = Scheduled {
            listing: true,
            ..Scheduled::default()
        };
        s.loading.insert(chat("a"));
        let (list, count) = (s.ask(), s.ask());
        assert!(!s.apply_hint(&chat("a"), count, hint(2)));
        assert!(s.apply_list(&chat("a"), list, vec![message("a", "a1", 10)]));
        let again = s.ask();
        assert!(!s.apply_list(&chat("a"), again, vec![message("a", "a1", 10)]));
        // As many, but one was not sent at its time: the mark of that stays till a list with it comes.
        let failed = |failed| {
            let mut m = message("a", "a1", 10);
            m.failed = failed;
            vec![m]
        };
        let (list, count) = (s.ask(), s.ask());
        s.loading.insert(chat("a"));
        let told = ScheduledHint {
            failed: true,
            ..hint(1)
        };
        assert!(!s.apply_hint(&chat("a"), count, told));
        assert!(s.apply_list(&chat("a"), list, failed(false)));
        assert!(s.hints[&chat("a")].failed);
        let again = s.ask();
        assert!(!s.apply_list(&chat("a"), again, failed(true)));
        assert!(s.hints[&chat("a")].failed);
        // The list did not come, and a count of two came meanwhile: once more, but not for ever.
        let (list, count) = (s.ask(), s.ask());
        s.loading.insert(chat("a"));
        assert!(!s.apply_hint(&chat("a"), count, hint(2)));
        assert!(s.list_failed(&chat("a"), list, "offline".into()));
        let again = s.ask();
        assert!(!s.list_failed(&chat("a"), again, "offline".into()));
        assert_eq!(s.hints[&chat("a")].count, 2);
        // The count came first and is the same.
        let (list, count) = (s.ask(), s.ask());
        s.loading.insert(chat("a"));
        assert!(!s.apply_hint(&chat("a"), count, hint(1)));
        assert!(!s.apply_list(&chat("a"), list, vec![message("a", "a1", 10)]));
    }

    /// "Scheduled" open: a chat found with messages gets its list; a count that differs from the
    /// list asks again; none left drops the list.
    #[test]
    fn a_hint_asks_for_the_list_while_scheduled_is_open() {
        let mut s = Scheduled::default();
        let asked = s.ask();
        assert!(!s.apply_hint(&chat("a"), asked, hint(1)));
        s.listing = true;
        let asked = s.ask();
        assert!(s.apply_hint(&chat("a"), asked, hint(1)));
        let asked = s.ask();
        s.apply_list(&chat("a"), asked, vec![message("a", "a1", 10)]);
        let asked = s.ask();
        assert!(!s.apply_hint(&chat("a"), asked, hint(1)));
        let asked = s.ask();
        assert!(s.apply_hint(&chat("a"), asked, hint(2)));
        let asked = s.ask();
        assert!(!s.apply_hint(&chat("a"), asked, hint(0)));
        assert!(s.all().is_empty());
    }

    /// The user's total says whether chats are missing.
    #[test]
    fn the_total_tells_of_chats_not_known() {
        let mut s = Scheduled::default();
        let asked = s.ask();
        s.apply_hint(
            &chat("a"),
            asked,
            ScheduledHint {
                total: Some(3),
                ..hint(1)
            },
        );
        assert_eq!((s.found(), s.total), (1, Some(3)));
        let asked = s.ask();
        s.apply_hint(&chat("b"), asked, hint(2));
        assert_eq!(s.found(), 3);
    }

    /// Scheduling off: nothing is offered and nothing kept; a leaving or another account leaves
    /// nothing either, and what was asked before does not apply after.
    #[test]
    fn off_left_chats_and_another_account_leave_nothing() {
        let mut s = Scheduled::default();
        let asked = s.ask();
        s.apply_list(&chat("a"), asked, vec![message("a", "a1", 10)]);
        let asked = s.ask();
        s.apply_hint(
            &chat("a"),
            asked,
            ScheduledHint {
                enabled: false,
                ..hint(0)
            },
        );
        assert_eq!(s.enabled, Some(false));
        assert!(s.all().is_empty() && s.hints.is_empty());

        let asked = s.ask();
        s.apply_list(&chat("a"), asked, vec![message("a", "a1", 10)]);
        let pending = s.ask();
        s.forget_chat(&chat("a"));
        s.apply_list(&chat("a"), pending, vec![message("a", "a1", 10)]);
        assert!(s.all().is_empty() && !s.known.contains(&chat("a")));

        s.apply_item(message("b", "b1", 10));
        let session = s.session;
        s.reset();
        assert!(s.known.is_empty() && s.session == session + 1);
    }

    /// Scheduling is offered only once the connection has said the organization has it.
    #[test]
    fn scheduling_waits_for_the_connection_to_tell() {
        let mut s = Scheduled::default();
        assert!(!s.offers());
        s.enabled = Some(true);
        assert!(s.offers());
        s.turn_off();
        assert!(!s.offers());
    }

    /// Scheduling leaves the field as it is: the text goes only once Telemost has it. A retry
    /// goes with the payload id kept in the draft, looked for first, until the text changes.
    #[test]
    fn the_field_keeps_its_text_and_the_attempt_its_id() {
        const NOW: Timestamp = 1_794_300_000_000_000;
        let c = crate::ops::test_ctx();
        c.snap.set(mostik_core::mock::demo(NOW));
        let chat = c.snap.with_untracked(|s| s.chats[0].id.clone());
        let key = DraftKey::Chat(chat.clone());
        let typed = Draft {
            text: "later".into(),
            ..Draft::default()
        };
        drafts::put(c, &key, typed.clone());
        assert_eq!(field_args(c, &chat, NOW - 1, NOW), Err(tr().time_past.to_owned()));
        let (args, asked) = field_args(c, &chat, NOW + 60_000_000, NOW).unwrap().unwrap();
        assert_eq!((args.text.as_str(), args.send, args.taken_for), ("later", None, None));
        // It goes as the account of the page.
        assert_eq!(args.owner, c.snap.with_untracked(|s| s.me.clone()));
        assert_eq!((&asked, drafts::get(c, &key)), (&typed, typed.clone()));
        let attempt = TextSend {
            id: "up-1".into(),
            part: 0,
        };
        drafts::put(
            c,
            &key,
            Draft {
                schedule_retry: Some(attempt.clone()),
                schedule_at: Some(NOW + 30_000_000),
                ..typed.clone()
            },
        );
        // The attempt is looked for with the time it was for.
        let (args, asked) = field_args(c, &chat, NOW + 60_000_000, NOW).unwrap().unwrap();
        assert_eq!(
            (args.send, args.taken_for),
            (Some(attempt.clone()), Some(NOW + 30_000_000))
        );
        // Found changed, or not found after its time: the next one is a new message.
        forget_attempt(c, &key, &asked);
        assert_eq!(drafts::get(c, &key), typed);
        // A draft kept without the time: as if it had gone by.
        drafts::put(
            c,
            &key,
            Draft {
                schedule_retry: Some(attempt.clone()),
                ..typed
            },
        );
        let (args, _) = field_args(c, &chat, NOW + 60_000_000, NOW).unwrap().unwrap();
        assert_eq!(
            (args.send, args.taken_for, args.changed),
            (Some(attempt.clone()), Some(0), false)
        );
        // Changed since, it is still looked for: Telemost may have it as it was.
        drafts::set_text(c, &key, "later, changed", None);
        let (args, _) = field_args(c, &chat, NOW + 60_000_000, NOW).unwrap().unwrap();
        assert_eq!(
            (args.send, args.taken_for, args.changed),
            (Some(attempt), Some(0), true)
        );
        drafts::drop_draft(c, &key);
        assert_eq!(field_args(c, &chat, NOW + 60_000_000, NOW), Ok(None));
    }

    /// Telemost having the attempt of a field (listed, moved, sent) settles it: the same text
    /// takes the draft away; a text changed since leaves the field's as a message of its own.
    #[test]
    fn an_attempt_telemost_has_settles_the_field() {
        const NOW: Timestamp = 1_794_300_000_000_000;
        let c = crate::ops::test_ctx();
        c.snap.set(mostik_core::mock::demo(NOW));
        let chat = c.snap.with_untracked(|s| s.chats[0].id.clone());
        let key = DraftKey::Chat(chat.clone());
        let attempt = TextSend {
            id: "up-1".into(),
            part: 0,
        };
        let payload = attempt.payload(0);
        let kept = Draft {
            text: "later".into(),
            schedule_retry: Some(attempt),
            schedule_at: Some(NOW),
            ..Draft::default()
        };
        drafts::put(c, &key, kept.clone());
        settle(c, &chat, "another", "later");
        assert_eq!(drafts::get(c, &key), kept);
        // Being scheduled, the field settles itself.
        c.scheduled.update(|s| {
            s.pending.insert(chat.clone());
        });
        settle(c, &chat, &payload, "later");
        assert_eq!(drafts::get(c, &key), kept);
        c.scheduled.update(|s| {
            s.pending.clear();
        });
        settle(c, &chat, &payload, "changed in Scheduled");
        let left = drafts::get(c, &key);
        assert_eq!(
            (left.text.as_str(), left.schedule_retry, left.schedule_at),
            ("later", None, None)
        );
        drafts::put(c, &key, kept);
        settle(c, &chat, &payload, " later ");
        assert!(drafts::get(c, &key).is_empty());
    }

    /// A field sent now with an attempt to schedule it never answered (#141).
    #[test]
    fn an_attempt_never_answered_goes_once() {
        const NOW: Timestamp = 1_794_300_000_000_000;
        let c = crate::ops::test_ctx();
        let id = chat("a");
        let key = DraftKey::Chat(id.clone());
        let attempt = TextSend {
            id: "up-1".into(),
            part: 0,
        };
        let asked = Draft {
            text: "later".into(),
            schedule_retry: Some(attempt.clone()),
            schedule_at: Some(0),
            ..Draft::default()
        };
        let sent_as = |files| SentField {
            draft: asked.clone(),
            was: Some(NOW),
            files,
        };
        let tell = |now: &Draft, echo: Option<&str>, result| {
            drafts::put(c, &key, now.clone());
            c.error.set(None);
            let sent = std::cell::Cell::new(None);
            attempt_told(c, &id, &sent_as(vec![]), echo.map(str::to_owned), result, |with_text| {
                sent.set(Some(with_text))
            });
            (
                sent.get(),
                drafts::get(c, &key),
                c.error.with_untracked(Option::is_some),
            )
        };
        let plain = Draft {
            schedule_retry: None,
            schedule_at: None,
            ..asked.clone()
        };
        // Telemost never had it: it goes as any text.
        let missing = || Ok(cmd::AttemptNow::Missing);
        // It goes as any text, but as the same message.
        let again = Draft {
            retry: Some(drafts::TextRetry {
                send: attempt.clone(),
                parts: Default::default(),
                before: None,
            }),
            ..plain.clone()
        };
        assert_eq!(tell(&asked, None, missing()), (Some(true), again, false));
        // Changed meanwhile, it does not go unsaid.
        let typed = Draft {
            text: "something else".into(),
            ..Draft::default()
        };
        assert_eq!(tell(&typed, None, missing()), (None, typed.clone(), true));
        // Telemost had it and has sent it.
        let had = || {
            let mut m = message("a", "a1", NOW);
            (m.payload_id, m.text) = (Some(attempt.payload(0)), "later".into());
            Ok(cmd::AttemptNow::Sent(Box::new(m)))
        };
        assert_eq!(tell(&asked, None, had()), (None, Draft::default(), false));
        assert_eq!(tell(&typed, None, had()), (None, typed, false));
        // Its echo came before the answer, whatever that is.
        for answer in [had(), missing(), Err("offline".into())] {
            assert_eq!(tell(&asked, Some("later"), answer), (None, Draft::default(), false));
        }
        // Sent with a text changed elsewhere: what the field has is a message of its own.
        assert_eq!(tell(&asked, Some("changed"), missing()), (None, plain.clone(), false));
        // Files sent with it go after it, without its text.
        drafts::put(c, &key, asked.clone());
        let file = bridge::PendingFile {
            path: "/a.png".into(),
            source: None,
            name: "a.png".into(),
            size: 1,
            image: true,
            modified: Some(1),
        };
        c.pending_files
            .update(|all| _ = all.insert((id.clone(), None), vec![file]));
        let alone = std::cell::Cell::new(None);
        let with_file = sent_as(files_of(c, &id));
        attempt_told(c, &id, &with_file, Some("later".into()), had(), |with_text| {
            alone.set(Some(with_text));
        });
        assert_eq!(alone.get(), Some(false));
        c.pending_files.update(|all| all.clear());
        // Not known whether it has: one not found next time may have been sent.
        assert_eq!(
            tell(&asked, None, Ok(cmd::AttemptNow::Unsure("timed out".into()))),
            (None, asked.clone(), true)
        );
        // Nothing was asked to be sent: the attempt has its time again.
        let timed = Draft {
            schedule_at: Some(NOW),
            ..asked.clone()
        };
        let uncertain = format!("{}offline", cmd::SCHEDULE_UNCERTAIN);
        assert_eq!(tell(&asked, None, Err(uncertain)), (None, timed, true));
        assert_eq!(
            tell(&asked, None, Err(cmd::SCHEDULE_MAYBE_SENT.to_owned())),
            (None, plain, true)
        );
        // Its echo comes while it is looked for: the field learns of it with the answer.
        drafts::put(c, &key, asked.clone());
        c.scheduled.update(|s| {
            s.pending.insert(id.clone());
            s.checking.insert(id.clone());
        });
        settle(c, &id, &attempt.payload(0), "later");
        assert_eq!(drafts::get(c, &key), asked);
        assert_eq!(
            c.scheduled.with_untracked(|s| s.told.get(&id).cloned()).as_deref(),
            Some("later")
        );
    }

    /// A field changed since its attempt is a message of its own, and the user is told of the earlier one
    /// before it goes (#177).
    #[test]
    fn a_field_changed_since_its_attempt_goes_once_the_user_knows() {
        const NOW: Timestamp = 1_794_300_000_000_000;
        let c = crate::ops::test_ctx();
        let id = chat("a");
        let key = DraftKey::Chat(id.clone());
        let attempt = TextSend {
            id: "up-1".into(),
            part: 0,
        };
        let went = Draft {
            text: "later".into(),
            schedule_retry: Some(attempt.clone()),
            schedule_at: Some(NOW),
            ..Draft::default()
        };
        let changed = || {
            drafts::put(c, &key, went.clone());
            drafts::change_options(c, &key, |o| o.important = true);
            c.error.set(None);
            drafts::get(c, &key)
        };
        let left = || {
            let draft = drafts::get(c, &key);
            (draft.text, draft.options.important, draft.schedule_retry.is_some())
        };
        let mut listed = message("a", "a1", NOW);
        (listed.payload_id, listed.text) = (Some(attempt.payload(0)), "later".into());
        // Listed, it takes neither the draft nor the attempt away, though the text is the same.
        changed();
        settle_all(c, std::slice::from_ref(&listed));
        assert_eq!(left(), ("later".into(), true, true));
        // Moved to an earlier time, it is looked for as of that time.
        let at = || drafts::get(c, &key).schedule_at;
        let moved = |send_at| ScheduledMessage {
            send_at,
            ..listed.clone()
        };
        settle_all(c, &[moved(NOW + 1)]);
        assert_eq!(at(), Some(NOW));
        settle_all(c, &[moved(NOW - 1)]);
        assert_eq!(at(), Some(NOW - 1));
        assert_eq!(first_time(&drafts::get(c, &key), NOW - 2), Some(NOW - 1));
        // Sent at its time, it leaves the field a message of its own.
        settle(c, &id, &attempt.payload(0), "later");
        assert_eq!(left(), ("later".into(), true, false));
        let tell = |result| {
            let sent = std::cell::Cell::new(false);
            let asked = SentField {
                draft: changed(),
                was: Some(NOW),
                files: vec![],
            };
            attempt_told(c, &id, &asked, None, result, |_| sent.set(true));
            (sent.get(), left().2, c.error.get_untracked())
        };
        // Telemost has it: nothing goes, and the next time the field does.
        let told = Some(tr().earlier_scheduled.to_owned());
        assert_eq!(tell(Err(cmd::SCHEDULE_CHANGED.to_owned())), (false, false, told));
        // Sent at its time meanwhile, it is not what the field has: that has not gone.
        c.error.set(None);
        let asked = SentField {
            draft: changed(),
            was: Some(NOW),
            files: vec![],
        };
        let never = |_| panic!("sent");
        let echo = Some("later".to_owned());
        attempt_told(c, &id, &asked, echo, Err(cmd::SCHEDULE_MAYBE_SENT.to_owned()), never);
        assert_eq!(left(), ("later".into(), true, false));
        assert_eq!(c.error.get_untracked().as_deref(), Some(tr().earlier_sent));
        // Deleted in "Scheduled", it is looked for no more; another message deleted changes nothing.
        changed();
        deleted(c, &id, "another");
        assert_eq!(left(), ("later".into(), true, true));
        deleted(c, &id, &attempt.payload(0));
        assert_eq!(left(), ("later".into(), true, false));
        // Telemost never had it: the field goes, under an id of its own.
        assert_eq!(tell(Ok(cmd::AttemptNow::Missing)), (true, false, None));
        assert_eq!(drafts::get(c, &key).retry, None);
        // Changed back, it is the message listed.
        changed();
        drafts::change_options(c, &key, |o| o.important = false);
        settle_all(c, std::slice::from_ref(&listed));
        assert!(drafts::get(c, &key).is_empty());
    }

    /// While "Scheduled" sends the message of the attempt, the field is not sent.
    #[test]
    fn a_field_waits_for_its_message_in_scheduled() {
        let mut c = crate::ops::test_ctx();
        c.live = true;
        let id = chat("a");
        let schedule_retry = Some(TextSend {
            id: "up-1".into(),
            part: 0,
        });
        let mut m = message("a", "a1", 5);
        m.payload_id = schedule_retry.as_ref().map(|a| a.payload(0));
        c.scheduled.update(|s| {
            s.begin(&m);
            s.lists.insert(id.clone(), vec![m]);
        });
        let draft = Draft {
            text: "later".into(),
            schedule_retry,
            ..Draft::default()
        };
        drafts::put(c, &DraftKey::Chat(id.clone()), draft);
        send_field(c, id.clone(), |_| panic!("sent"));
        assert!(!c.scheduled.with_untracked(|s| s.pending.contains(&id)));
    }

    /// Without such an attempt a send goes at once.
    #[test]
    fn a_field_never_scheduled_goes_at_once() {
        let c = crate::ops::test_ctx();
        let key = DraftKey::Chat(chat("a"));
        drafts::put(
            c,
            &key,
            Draft {
                text: "now".into(),
                ..Draft::default()
            },
        );
        let sent = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = sent.clone();
        send_field(c, chat("a"), move |_| count.set(count.get() + 1));
        assert_eq!(sent.get(), 1);
        assert!(!c.scheduled.with_untracked(|s| s.pending.contains(&chat("a"))));
    }

    /// An attempt keeps the earliest time it was for; one kept without it gets none until settled.
    #[test]
    fn an_attempt_without_its_time_gets_none() {
        let attempt = Some(TextSend {
            id: "up-1".into(),
            part: 0,
        });
        assert_eq!(first_time(&Draft::default(), 50), Some(50));
        let timed = Draft {
            schedule_retry: attempt.clone(),
            schedule_at: Some(30),
            ..Draft::default()
        };
        assert_eq!((first_time(&timed, 50), first_time(&timed, 20)), (Some(30), Some(20)));
        let untimed = Draft {
            schedule_retry: attempt,
            ..Draft::default()
        };
        assert_eq!(first_time(&untimed, 50), None);
    }

    /// The field empties after scheduling only when it has what was scheduled: the caret aside.
    #[test]
    fn a_field_changed_meanwhile_is_not_emptied() {
        let asked = Draft {
            text: "later".into(),
            ..Draft::default()
        };
        let moved = Draft {
            caret: Some(2),
            ..asked.clone()
        };
        assert!(unchanged(&moved, &asked));
        let typed = Draft {
            text: "later!".into(),
            ..asked.clone()
        };
        assert!(!unchanged(&typed, &asked));
        let mut switched = asked.clone();
        switched.options.silent = !switched.options.silent;
        assert!(!unchanged(&switched, &asked));
    }

    /// A list and a hint are asked for together: a hint asked later, with the same count, does not
    /// make the list with a new time stale, and an earlier hint does not undo a later list.
    #[test]
    fn a_list_and_a_hint_apply_each_by_its_own_revision() {
        let mut s = Scheduled::default();
        let a = s.ask();
        s.apply_list(&chat("a"), a, vec![message("a", "a1", 18)]);
        let (list, hint_rev) = (s.ask(), s.ask());
        assert!(!s.apply_hint(&chat("a"), hint_rev, hint(1)));
        s.apply_list(&chat("a"), list, vec![message("a", "a1", 10)]);
        assert_eq!(s.all()[0].send_at, 10);
        let (old_hint, newer_list) = (s.ask(), s.ask());
        s.apply_list(&chat("a"), newer_list, vec![message("a", "a1", 10)]);
        assert!(!s.apply_hint(&chat("a"), old_hint, hint(0)));
        assert_eq!((texts(&s), s.hints[&chat("a")].count), (vec!["a1".to_owned()], 1));
    }

    /// One change of a message at a time: a second waits for the first to end.
    #[test]
    fn a_message_changes_one_change_at_a_time() {
        let mut s = Scheduled::default();
        let (a, b) = (message("a", "a1", 1), message("a", "a2", 2));
        assert!(s.begin(&a));
        assert!(!s.begin(&a));
        assert!(s.begin(&b));
        s.busy.remove(&a.id);
        assert!(s.begin(&a));
        // Nor while the field of its chat is being sent, which may be the same message.
        s.busy.clear();
        s.checking.insert(chat("a"));
        assert!(!s.begin(&a) && s.begin(&message("b", "b1", 1)));
    }

    /// A row finds its message by chat and id, whatever else the lists have.
    #[test]
    fn a_row_finds_its_own_message() {
        let mut s = Scheduled::default();
        let asked = s.ask();
        s.apply_list(&chat("a"), asked, vec![message("a", "a1", 30), message("a", "a2", 10)]);
        let id = ScheduledId("\"a1\"".into());
        assert_eq!(s.message(&chat("a"), &id).map(|m| m.send_at), Some(30));
        assert_eq!(s.message(&chat("b"), &id), None);
    }

    /// An answer for an editor closed and opened again does not close the new one.
    #[test]
    fn each_editor_has_its_number() {
        let mut s = Scheduled::default();
        let first = s.open_editor();
        let second = s.open_editor();
        assert_ne!(first, second);
        assert_eq!(s.editor, second);
    }
}
