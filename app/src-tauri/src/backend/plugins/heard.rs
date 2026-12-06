//! The new messages of the chats plugins may read, as Mostik gets them: what an agent waits for costs no
//! request to Telemost. A wait goes on without the plugin: it says what it waits for and is called again
//! with what came.
//!
//! Best effort, and says so: the last messages are kept, of chats a plugin may read and only since it
//! may, and a cursor says where a wait went on to. Where Mostik was not connected, or messages are gone
//! from here, the wait tells that some may be missing. The user's own messages, and so those agents
//! wrote in their name, are none of these: no agent answers itself.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use mostik_core::{Message, User};
use mostik_plugin_api::{Await, Heard as Came, HeardView, MessageView, limits};
use tauri::{AppHandle, Manager};
use tokio::sync::watch;

use super::{ForAgent, MAX_GRANTS, MESSAGES_PER_GRANT, access, audit_in, lock, reads, stopped};
use crate::backend::{AppState, Shared, live, notify};

/// The most messages kept, of one chat and in all.
const KEPT_OF_CHAT: usize = 60;
const KEPT: usize = 400;
/// How long after the first message a wait gives others the time to come: people write a thought in
/// several.
const SETTLES: Duration = Duration::from_millis(1500);
/// The longest word and author a wait looks for.
const MAX_WORD: usize = limits::MAX_AWAIT_WORD;
/// The longest word and author a wait may name before what is hidden in them is set aside.
const MAX_WAIT_WORD: usize = 4 * MAX_WORD;
/// The longest chat ID a wait may name: those a plugin gets are 33 characters.
const MAX_CHAT_ID: usize = 64;

/// A message heard.
#[derive(Debug, Clone)]
struct One {
    n: u64,
    /// The session it is of.
    generation: u64,
    message: Message,
    user: Option<User>,
    to_me: bool,
}

impl One {
    fn chat(&self) -> &str {
        &self.message.chat_id.0
    }
}

#[derive(Debug)]
struct Inner {
    /// The last number given. Numbers are of the time since `began`, in microseconds, never counts: a cursor
    /// goes to a plugin, and how many messages came is of chats it may not read too.
    n: u64,
    began: Instant,
    epoch: u32,
    list: VecDeque<One>,
    /// Where Mostik was not connected.
    gap: u64,
    /// The last message of each chat that is gone from the list.
    dropped: BTreeMap<String, u64>,
}

impl Default for Inner {
    fn default() -> Self {
        Inner {
            n: 0,
            began: Instant::now(),
            epoch: epoch(),
            list: VecDeque::new(),
            gap: 0,
            dropped: BTreeMap::new(),
        }
    }
}

impl Inner {
    /// The number of now: what came before has it or a smaller one, what comes after a greater one.
    fn now(&mut self) -> u64 {
        let now = u64::try_from(self.began.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.n = self.n.max(now);
        self.n
    }

    fn next(&mut self) -> u64 {
        self.n = self.now() + 1;
        self.n
    }

    fn cursor(&self, n: u64) -> String {
        format!("{:x}-{n}", self.epoch)
    }

    /// Where a wait with cursor `after` goes on from, and whether it is a cursor of this session.
    fn from(&mut self, after: Option<&str>) -> (u64, bool) {
        let now = self.now();
        let Some(after) = after else {
            return (now, true);
        };
        let parsed = after.split_once('-').and_then(|(epoch, n)| {
            let n = n.parse::<u64>().ok().filter(|n| *n <= now)?;
            (u32::from_str_radix(epoch, 16).ok()? == self.epoch).then_some(n)
        });
        (parsed.unwrap_or(now), parsed.is_some())
    }

    fn push(&mut self, one: impl FnOnce(u64) -> One) {
        let one = one(self.next());
        let mut of: BTreeMap<&str, usize> = BTreeMap::new();
        for o in &self.list {
            *of.entry(o.chat()).or_default() += 1;
        }
        // The chat with the most gives way, not the one that is quiet: that may be another plugin's.
        let busiest = of.iter().max_by_key(|(_, n)| **n).map(|(chat, _)| (*chat).to_owned());
        let full = of.get(one.chat()).is_some_and(|n| *n >= KEPT_OF_CHAT);
        let goes = if full {
            Some(one.chat().to_owned())
        } else {
            busiest.filter(|_| self.list.len() >= KEPT)
        };
        if let Some(at) = goes.and_then(|chat| self.list.iter().position(|o| o.chat() == chat))
            && let Some(gone) = self.list.remove(at)
        {
            self.dropped.insert(gone.message.chat_id.0, gone.n);
        }
        self.list.push_back(one);
    }

    /// What a wait since `from` may have missed of chats `of`.
    fn missed_since(&self, from: u64, of: impl Fn(&str) -> bool) -> Vec<String> {
        let mut missed = vec![];
        if from < self.gap {
            missed.push("reconnected".to_owned());
        }
        if self.dropped.iter().any(|(chat, n)| from < *n && of(chat)) {
            missed.push("expired".to_owned());
        }
        missed
    }
}

/// When a right ends, by both clocks (see `access::not_over`).
type Until = Option<(Instant, u64)>;

/// See the module.
pub(super) struct Heard {
    /// The chats some plugin may read now, until when, of this session: a message that comes looks here alone, so it
    /// waits for nothing.
    chats: StdMutex<(u64, BTreeMap<String, Until>)>,
    inner: StdMutex<Inner>,
    news: watch::Sender<u64>,
}

impl Default for Heard {
    fn default() -> Self {
        Heard {
            chats: StdMutex::default(),
            inner: StdMutex::default(),
            news: watch::channel(0).0,
        }
    }
}

fn epoch() -> u32 {
    let mut bytes = [0u8; 4];
    let _ = getrandom::fill(&mut bytes);
    u32::from_le_bytes(bytes)
}

impl Heard {
    /// The session ended: nothing of it stays, and no cursor of it is one of the next.
    pub(super) fn end(&self) {
        lock(&self.chats).1.clear();
        *lock(&self.inner) = Inner::default();
        self.news.send_modify(|n| *n += 1);
    }

    /// The connection ended: what is written until the next one is not heard.
    pub(super) fn gap(&self) {
        let mut inner = lock(&self.inner);
        inner.gap = inner.next();
    }
}

/// A message came over the connection of session `generation`. Kept when a plugin may read its chat.
pub(in crate::backend) fn note_message(
    app: &AppHandle,
    shared: &Arc<StdMutex<Shared>>,
    generation: u64,
    m: &Message,
    author: Option<&User>,
) {
    if m.system.is_some() || m.call.is_some() {
        return;
    }
    let state = app.state::<AppState>();
    if !state.session.is_current(generation) {
        return;
    }
    let readable = {
        let chats = lock(&state.plugins.heard.chats);
        let until = chats.1.get(&m.chat_id.0);
        chats.0 == generation && until.is_some_and(|until| access::not_over(*until, Instant::now()))
    };
    // Of a chat no plugin reads nothing is kept, nor the shared state taken for it.
    if !readable {
        return;
    }
    let Ok(sh) = shared.lock() else { return };
    let Some(me) = sh.me.clone().filter(|_| readable) else {
        return;
    };
    let follows = m
        .thread_parent
        .is_some_and(|parent| sh.follows(&(m.chat_id.0.clone(), parent)));
    let to_me = follows
        || !m.chat_id.0.contains('/')
        || m.forwarded.iter().any(|f| f.reply && f.author == me)
        || notify::mentions_me(&sh, m);
    drop(sh);
    let heard = &state.plugins.heard;
    {
        let mut inner = lock(&heard.inner);
        let same = |o: &One| {
            let o = &o.message;
            (&o.chat_id, o.ts, o.thread_parent) == (&m.chat_id, m.ts, m.thread_parent)
        };
        if let Some(at) = inner.list.iter().position(same) {
            // An edit of one that waits to be read: it is read as it is now.
            inner.list[at].message = m.clone();
            return;
        }
        if m.edited || m.author == me {
            return;
        }
        inner.push(|n| One {
            n,
            generation,
            message: m.clone(),
            user: author.cloned(),
            to_me,
        });
    }
    heard.news.send_modify(|n| *n += 1);
}

/// The chats plugins may read now.
pub(super) fn note_access(app: &AppHandle) {
    let state = app.state::<AppState>();
    let generation = state.session.current();
    let inner = lock(&state.plugins.inner);
    let mut chats: BTreeMap<String, Until> = BTreeMap::new();
    if inner.account == Some(generation) {
        for e in inner.plugins.iter().filter(|e| e.record.enabled) {
            let held = inner.held(&e.record.id, generation, e.record.install);
            for g in held.filter(|g| g.right.is_read()) {
                let until = chats.entry(g.chat.clone()).or_insert(g.until);
                // The longest of them.
                *until = until.zip(g.until).map(|(a, b)| a.max(b));
            }
        }
    }
    // Under the lock: what was found before is not written after.
    *lock(&state.plugins.heard.chats) = (generation, chats);
}

/// A message of those heard is gone.
pub(in crate::backend) fn note_deleted(app: &AppHandle, chat: &str, ts: u64, thread: Option<u64>) {
    let state = app.state::<AppState>();
    let mut inner = lock(&state.plugins.heard.inner);
    inner.list.retain(|o| {
        let o = &o.message;
        (o.chat_id.0.as_str(), o.ts, o.thread_parent) != (chat, ts, thread)
    });
}

/// `s` with its case set aside, and ё as е: people write either.
fn folded(s: &str) -> String {
    let lower = s.chars().flat_map(char::to_lowercase);
    lower.map(|c| if c == 'ё' { 'е' } else { c }).collect()
}

/// What a wait is for, checked.
struct Wanted {
    chats: BTreeSet<String>,
    thread: Option<u64>,
    to_me: bool,
    author: Option<String>,
    any_of: Vec<String>,
}

impl Wanted {
    fn of(wait: &Await) -> Result<Self, String> {
        if wait.any_of.len() > limits::MAX_AWAIT_WORDS || (wait.thread.is_some() && wait.chats.len() != 1) {
            return Err("a wait for replies names the thread's chat alone; not so many words".into());
        }
        // No more chats than a plugin may be let read, each an ID as it gets them (`c` and 32 digits).
        if wait.chats.len() > MAX_GRANTS || wait.chats.iter().any(|c| c.len() > MAX_CHAT_ID) {
            return Err(format!(
                "a wait names at most {MAX_GRANTS} chats, by the IDs it gets for them"
            ));
        }
        // A word is refused, not cut: a part of it, or nothing left of it, would wait for more than
        // asked. One of plain spaces alone is none, as an empty one. Its length as written: `İ` is two
        // characters once its case is set aside.
        let word = |s: &str| -> Result<Option<String>, String> {
            if s.chars().all(|c| c == ' ') {
                return Ok(None);
            }
            let kept = (s.chars().nth(MAX_WAIT_WORD).is_none())
                .then(|| mostik_plugin_api::cleaned(s, false, MAX_WAIT_WORD).trim().to_owned())
                .filter(|w| !w.is_empty() && w.chars().count() <= MAX_WORD);
            kept.map(|w| Some(folded(&w)))
                .ok_or_else(|| format!("a word or author of a wait is 1 to {MAX_WORD} characters, none of them hidden"))
        };
        Ok(Wanted {
            chats: wait.chats.iter().cloned().collect(),
            thread: wait.thread,
            to_me: wait.to_me,
            author: wait.author.as_deref().map(word).transpose()?.flatten(),
            any_of: wait
                .any_of
                .iter()
                .filter_map(|s| word(s).transpose())
                .collect::<Result<_, _>>()?,
        })
    }

    /// Whether `one`, of a chat the plugin knows as `seen`, may be one waited for, whatever it says.
    fn may_be(&self, one: &One, seen: &str) -> bool {
        (self.chats.is_empty() || self.chats.contains(seen))
            && self.thread.is_none_or(|t| one.message.thread_parent == Some(t))
            && (!self.to_me || one.to_me)
    }

    /// Whether `m`, as the plugin gets it, says what is waited for: what it does not get tells it nothing.
    fn says(&self, m: &MessageView) -> bool {
        if self.author.as_ref().is_some_and(|a| !folded(&m.author).contains(a)) {
            return false;
        }
        if self.any_of.is_empty() {
            return true;
        }
        let inside = m.quote.iter().chain(&m.forwarded).map(|q| &q.text);
        let mut texts = std::iter::once(&m.text).chain(&m.files).chain(inside);
        texts.any(|text| {
            let text = folded(text);
            self.any_of.iter().any(|w| text.contains(w))
        })
    }
}

/// Who waits: the plugin under its approval, in its session.
#[derive(Clone, Copy)]
struct Who<'a> {
    id: &'a str,
    install: u64,
    generation: u64,
}

/// A message that fits a wait, as the plugin gets it.
struct Fit {
    n: u64,
    /// The grant it is read by, and those what is inside it is.
    grant: u64,
    inside: BTreeSet<u64>,
    view: HeardView,
}

/// What fits `wanted` among the messages heard since `from`, the number of the last of them, and whether
/// the budget of some chat is spent.
async fn fits(app: &AppHandle, who: Who<'_>, wanted: &Wanted, from: u64) -> Result<(Vec<Fit>, u64, bool), String> {
    let state = app.state::<AppState>();
    let live = live(&state).await?;
    let mut spent = false;
    let (may, last, list) = {
        let mut plugins = lock(&state.plugins.inner);
        let now = Instant::now();
        let grants: &mut Vec<access::Grant> = plugins.grants.entry(who.id.to_owned()).or_default();
        let holds = |g: &access::Grant| g.right.is_read() && access::alive(g, now, who.generation, who.install);
        let may = grants.iter().filter(|g| holds(g));
        let may: Vec<(String, u64)> = may.map(|g| (g.chat.clone(), g.number)).collect();
        let mut inner = lock(&state.plugins.heard.inner);
        let mut list = vec![];
        for one in inner
            .list
            .iter()
            .filter(|o| o.n > from && o.generation == who.generation)
        {
            let grant = grants.iter_mut().find(|g| holds(g) && g.chat == one.chat());
            let Some(grant) = grant.filter(|g| !g.seen_as.is_empty() && wanted.may_be(one, &g.seen_as)) else {
                continue;
            };
            grant.begin_budget(now);
            // Nor does it learn whether what it does not get has the words.
            if grant.read >= MESSAGES_PER_GRANT {
                spent = true;
                continue;
            }
            list.push((one.clone(), grant.seen_as.clone(), grant.number));
        }
        (may, inner.now(), list)
    };
    let mut fits = vec![];
    for (one, seen, grant) in list {
        let users: Vec<User> = one.user.clone().into_iter().collect();
        let Some(read) = reads::read(&live, std::slice::from_ref(&one.message), &users).pop() else {
            continue;
        };
        let inside = RefCell::new(BTreeSet::new());
        let message = read.into_view(&seen, |chat| {
            let by = may.iter().find(|(granted, _)| reads::of_chat(chat, granted));
            inside.borrow_mut().extend(by.map(|(_, number)| *number));
            by.is_some()
        });
        if wanted.says(&message) {
            fits.push(Fit {
                n: one.n,
                grant,
                inside: inside.into_inner(),
                view: HeardView {
                    to_me: one.to_me,
                    direct: !one.chat().contains('/'),
                    message,
                },
            });
        }
    }
    Ok((fits, last, spent))
}

/// Waits for what plugin `id` wants, until `until` at most: what came, and the grants it was read by.
pub(super) async fn wait(
    app: &AppHandle,
    id: &str,
    install: u64,
    generation: u64,
    agent: &ForAgent,
    wait: &Await,
    until: Instant,
) -> Result<(Came, Vec<u64>), String> {
    let wanted = Wanted::of(wait)?;
    let who = Who {
        id,
        install,
        generation,
    };
    let state = app.state::<AppState>();
    let heard = &state.plugins.heard;
    // Before the first look: what comes from here on is not missed.
    let mut news = heard.news.subscribe();
    let (from, known, epoch) = {
        let mut inner = lock(&heard.inner);
        let (from, known) = inner.from(wait.after.as_deref());
        (from, known, inner.epoch)
    };
    let mut missed: Vec<String> = vec![];
    if !known {
        missed.push("restarted".to_owned());
    }
    let seconds = Duration::from_secs(u64::from(wait.seconds.min(limits::MAX_AWAIT)));
    let mut until = until.min(Instant::now() + seconds);
    // What was looked at and does not fit is not looked at again.
    let (mut looked, mut settled) = (from, false);
    loop {
        if let Some(why) = stopped(app, id, install, generation, Some(agent)) {
            return Err(why.into());
        }
        news.borrow_and_update();
        if !settled {
            // Not connected: what came is looked at once it is again, or by the next wait.
            let (fit, last, spent) = match fits(app, who, &wanted, looked).await {
                Ok(found) => found,
                Err(_) => (vec![], looked, false),
            };
            if lock(&heard.inner).epoch != epoch {
                return Err("the session ended".into());
            }
            looked = if fit.is_empty() { last } else { looked };
            if spent {
                missed.push("budget".to_owned());
            }
            if !fit.is_empty() {
                settled = true;
                until = until.min(Instant::now() + SETTLES);
            }
        }
        if settled && Instant::now() >= until {
            break;
        }
        if Instant::now() >= until {
            // Nothing came: the next wait goes on from what was looked at.
            missed.extend(missed_of(app, who, &wanted, from));
            let came = Came {
                messages: vec![],
                cursor: lock(&heard.inner).cursor(looked),
                more: false,
                missed: once(missed),
            };
            return Ok((came, vec![]));
        }
        // News, the end, or a look whether it is still wanted. Once something came, its time to settle.
        let look = until
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(1));
        if settled {
            tokio::time::sleep(look).await;
        } else {
            let _ = tokio::time::timeout(look, news.changed()).await;
        }
    }
    collect(app, who, &wanted, from, epoch, missed).await
}

/// `list` with each once, in order.
fn once(list: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    list.into_iter().filter(|s| seen.insert(s.clone())).collect()
}

/// What a wait since `from` may have missed of the chats it is for and may read.
fn missed_of(app: &AppHandle, who: Who<'_>, wanted: &Wanted, from: u64) -> Vec<String> {
    let state = app.state::<AppState>();
    let plugins = lock(&state.plugins.inner);
    let may: BTreeSet<&str> = plugins
        .held(who.id, who.generation, who.install)
        .filter(|g| g.right.is_read() && (wanted.chats.is_empty() || wanted.chats.contains(&g.seen_as)))
        .map(|g| g.chat.as_str())
        .collect();
    lock(&state.plugins.heard.inner).missed_since(from, |chat| may.contains(chat))
}

/// The messages heard since `from`, as many as fit, each taken from the budget of its chat's grant. Each
/// chat they are of has a line in the log, as a page read of it has.
async fn collect(
    app: &AppHandle,
    who: Who<'_>,
    wanted: &Wanted,
    from: u64,
    epoch: u32,
    mut missed: Vec<String>,
) -> Result<(Came, Vec<u64>), String> {
    let state = app.state::<AppState>();
    let (fits, mut last, spent) = fits(app, who, wanted, from).await?;
    if spent {
        missed.push("budget".to_owned());
    }
    let mut more = false;
    let mut room = HEARD_BYTES;
    let mut messages: Vec<HeardView> = vec![];
    let mut by: BTreeSet<u64> = BTreeSet::new();
    let mut read: BTreeSet<String> = BTreeSet::new();
    {
        let mut plugins = lock(&state.plugins.inner);
        let now = Instant::now();
        let grants = plugins.grants.entry(who.id.to_owned()).or_default();
        for Fit { n, grant, inside, view } in fits {
            let size = serde_json::to_vec(&view).map_or(usize::MAX, |v| v.len());
            if messages.len() >= limits::MAX_HEARD || (size > room && !messages.is_empty()) {
                // The next wait goes on with this one.
                (more, last) = (true, n - 1);
                break;
            }
            let held = |g: &&mut access::Grant| g.number == grant && access::alive(g, now, who.generation, who.install);
            let Some(g) = grants.iter_mut().find(held) else {
                continue;
            };
            g.begin_budget(now);
            if g.read >= MESSAGES_PER_GRANT {
                missed.push("budget".to_owned());
                continue;
            }
            g.read += 1;
            read.insert(g.chat.clone());
            room = room.saturating_sub(size);
            by.insert(grant);
            by.extend(inside);
            messages.push(view);
        }
    }
    missed.extend(missed_of(app, who, wanted, from));
    let cursor = {
        let inner = lock(&state.plugins.heard.inner);
        if inner.epoch != epoch {
            return Err("the session ended".into());
        }
        inner.cursor(last)
    };
    // Not under the lock of what is heard: the log takes that of the plugins, which is taken before it.
    for chat in &read {
        audit_in(app, who.generation, who.id, "read", Some(chat), "ok");
    }
    let came = Came {
        messages,
        cursor,
        more,
        missed: once(missed),
    };
    Ok((came, by.into_iter().collect()))
}

/// The most one wait brings, in bytes of JSON; one message by itself is brought whatever its size, which is
/// less than what a plugin gets at once.
const HEARD_BYTES: usize = 64 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    fn one(n: u64, chat: &str) -> One {
        One {
            n,
            generation: 1,
            message: Message {
                chat_id: mostik_core::ChatId(chat.into()),
                ts: n,
                author: mostik_core::UserId("u".into()),
                text: "The Release is Ready".into(),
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
                reads: None,
            },
            user: None,
            to_me: false,
        }
    }

    fn wanted(wait: Await) -> Wanted {
        Wanted::of(&wait).unwrap()
    }

    #[test]
    fn a_cursor_goes_on_from_where_it_was() {
        let mut inner = Inner {
            epoch: 0xab,
            ..Inner::default()
        };
        let mut numbers = vec![];
        for _ in 0..3 {
            inner.push(|n| one(n, "a"));
            numbers.push(inner.n);
        }
        assert!(numbers.is_sorted_by(|a, b| a < b));
        let (now, known) = inner.from(None);
        assert!(known && now >= numbers[2]);
        let second = numbers[1];
        let cursor = inner.cursor(second);
        assert_eq!(cursor, format!("ab-{second}"));
        assert_eq!(inner.from(Some(&cursor)), (second, true));
        // Of another run, of the future, or not one at all.
        let future = format!("ab-{}", u64::MAX);
        for bad in [&format!("ac-{second}"), &future, "ab", "", "ab-x", "ab--1", "-2"] {
            let (from, known) = inner.from(Some(bad));
            assert!(!known && from >= numbers[2], "{bad}");
        }
        assert_eq!(inner.missed_since(second, |_| true), [""; 0]);
        // Not connected for a while after it.
        inner.gap = inner.next();
        assert_eq!(inner.missed_since(second, |_| false), ["reconnected"]);
        assert_eq!(inner.missed_since(inner.gap, |_| true), [""; 0]);
        // What comes after a look has a greater number, also at once.
        let looked = inner.now();
        inner.push(|n| one(n, "a"));
        assert!(inner.n > looked);
    }

    #[test]
    fn a_cursor_does_not_tell_how_many_messages_came_in_other_chats() {
        let (mut busy, mut quiet) = (Inner::default(), Inner::default());
        for _ in 0..10 {
            busy.push(|n| one(n, "of another plugin"));
        }
        let slack = u64::try_from(busy.began.elapsed().as_micros()).unwrap();
        assert!(busy.now() <= slack + 1_000_000 && quiet.now() <= slack + 1_000_000);
        // Nothing of other chats is missed by a wait for those it may read.
        for _ in 0..KEPT_OF_CHAT + 1 {
            busy.push(|n| one(n, "of another plugin"));
        }
        assert_eq!(busy.missed_since(0, |chat| chat == "its own"), [""; 0]);
        assert_eq!(busy.missed_since(0, |chat| chat == "of another plugin"), ["expired"]);
    }

    #[test]
    fn a_busy_chat_pushes_out_only_its_own_messages() {
        let mut inner = Inner::default();
        inner.push(|n| one(n, "quiet"));
        for _ in 0..KEPT_OF_CHAT + 5 {
            inner.push(|n| one(n, "busy"));
        }
        let of = |inner: &Inner, chat: &str| inner.list.iter().filter(|o| o.chat() == chat).count();
        assert_eq!(of(&inner, "quiet"), 1);
        assert_eq!(of(&inner, "busy"), KEPT_OF_CHAT);
        // What went while a wait was on is told.
        let gone = inner.dropped["busy"];
        assert_eq!(inner.missed_since(gone - 1, |_| true), ["expired"]);
        assert_eq!(inner.missed_since(gone, |_| true), [""; 0]);
        // Many busy chats give way to one another, not the quiet one to them.
        for i in 0..20 {
            for _ in 0..KEPT_OF_CHAT {
                inner.push(|n| one(n, &format!("chat {i}")));
            }
        }
        assert_eq!(inner.list.len(), KEPT);
        assert_eq!(of(&inner, "quiet"), 1);
        assert!(!inner.dropped.contains_key("quiet"));
    }

    #[test]
    fn a_wait_is_for_what_it_says() {
        let mut m = one(1, "a");
        assert!(wanted(Await::default()).may_be(&m, "s"));
        let chats = |list: &[&str]| Await {
            chats: list.iter().map(|s| (*s).to_owned()).collect(),
            ..Await::default()
        };
        assert!(wanted(chats(&["s", "t"])).may_be(&m, "s") && !wanted(chats(&["t"])).may_be(&m, "s"));
        let quoted = |text: &str| mostik_plugin_api::QuoteView {
            text: text.into(),
            ..Default::default()
        };
        let mut says = MessageView {
            author: "Anna".into(),
            text: "The Release is Ready".into(),
            ..Default::default()
        };
        let words = |list: &[&str]| Await {
            any_of: list.iter().map(|s| (*s).to_owned()).collect(),
            ..Await::default()
        };
        assert!(wanted(words(&["nothing", "RELEASE"])).says(&says));
        assert_eq!(folded("Ёлка"), folded("ЕЛКА"));
        assert!(!wanted(words(&["nothing"])).says(&says));
        // Also in what it quotes and passes on, as far as the plugin gets it, and in the names of files.
        says.quote = Some(quoted("the first build"));
        says.forwarded = vec![quoted(""), quoted("Смотрите Ёлку")];
        says.files = vec!["Plan.pdf".into()];
        for word in ["build", "елк", "plan"] {
            assert!(wanted(words(&[word])).says(&says), "{word}");
        }
        let author = |a: &str| Await {
            author: Some(a.into()),
            ..Await::default()
        };
        assert!(wanted(author("ann")).says(&says) && !wanted(author("boris")).says(&says));
        let to_me = Await {
            to_me: true,
            ..Await::default()
        };
        assert!(!wanted(to_me.clone()).may_be(&m, "s"));
        m.to_me = true;
        assert!(wanted(to_me).may_be(&m, "s"));
        let thread = Await {
            thread: Some(5),
            ..chats(&["s"])
        };
        assert!(!wanted(thread.clone()).may_be(&m, "s"));
        m.message.thread_parent = Some(5);
        assert!(wanted(thread.clone()).may_be(&m, "s"));
        // A thread is of one chat.
        assert!(
            Wanted::of(&Await {
                chats: vec![],
                ..thread
            })
            .is_err()
        );
        // No more chats than a plugin may read, nor IDs of no chat it gets; a long word is cut.
        let many: Vec<String> = (0..=MAX_GRANTS).map(|i| format!("c{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(Wanted::of(&chats(&many)).is_err());
        assert!(Wanted::of(&chats(&many[..MAX_GRANTS])).is_ok());
        assert!(Wanted::of(&chats(&["c".repeat(MAX_CHAT_ID + 1).as_str()])).is_err());
        // A long word is refused, not cut, and one of nothing but hidden characters; spaces and
        // hidden characters before a word do not hide it.
        let word = |w: String| Await {
            any_of: vec![w],
            ..chats(&["s"])
        };
        assert!(Wanted::of(&word("б".repeat(MAX_WAIT_WORD + 1))).is_err());
        let author = Await {
            author: Some("а".repeat(MAX_WAIT_WORD + 1)),
            ..chats(&["s"])
        };
        assert!(Wanted::of(&author).is_err());
        let hidden = format!("{}release", "\u{200B}".repeat(MAX_WAIT_WORD - 7));
        assert_eq!(wanted(word(hidden)).any_of, ["release"]);
        let spaces = format!("{}release", " ".repeat(MAX_WORD));
        assert_eq!(wanted(word(spaces)).any_of, ["release"]);
        assert!(Wanted::of(&word("б".repeat(MAX_WORD + 1))).is_err());
        assert!(Wanted::of(&word("\u{200B}".into())).is_err());
        assert!(Wanted::of(&word("\t\n".into())).is_err());
        assert!(Wanted::of(&word("İ".repeat(MAX_WORD))).is_ok());
        assert!(wanted(word(" ".into())).any_of.is_empty());
    }
}
