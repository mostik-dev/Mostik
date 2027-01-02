//! The messages AI agents write through plugins, in the user's name. A tool that says it writes answers
//! with one message; what becomes of it is decided here, not by the plugin or the agent:
//!
//! - it goes only to a chat the user lets the plugin write in, and only while that holds;
//! - where the right is to ask, it waits for the user's word, in a window of the app that shows all of
//!   it as it would go;
//! - the words the user set come before it, whatever the plugin and the agent write;
//! - its text is held to what a draft is, and mentions nobody; one that goes without asking has no link
//!   (a client or the server may fetch it, chat data in it);
//! - the same message again is the same one: an agent that asks again learns what became of it. Nothing
//!   is sent twice, and one whose sending was not answered is never sent again;
//! - there are few of them, in one chat and in all.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex as StdMutex, TryLockError};
use std::time::{Duration, Instant};

use mostik_core::ChatId;
use mostik_ipc::cmd::{self, Args, Out, OutgoingArgs, PluginPrefixArgs};
use mostik_ipc::plugins::{ChatRight, MAX_PREFIX, Outgoing, OutgoingAnswer, PluginEvent};
use mostik_plugin_api::{Manifest, Permission, ToolDecl, Writes};
use mostik_yandex::wire::{self, PushRequest, request_id};
use mostik_yandex::xiva_client::XivaError;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::watch;

use super::gate::{Ended, Refused};
use super::pending::{self, Pause, WAITS, admit, not_answered};
use super::{
    ForAgent, PLUGINS_EVENT, Record, audit_in, changed, dir, ensure_loaded, lock, own_words_problem, records_with,
    refuse_in_safe_mode, save_records, sha256_hex, snapshot, t, without_code,
};
use crate::backend::messages::sent_from_reply;
use crate::backend::{AppState, live, rejection, target_chat};

/// What goes before a message until the user sets something else.
const PREFIX: &str = "AI:";
/// The most that wait at once, of one plugin and of all.
const MOST_OF_ONE: usize = 3;
const MOST_WAITING: usize = 5;
/// How many may be put to the user in [`ASKS_TIME`], of one plugin and of all; and after so many of a
/// plugin refused one after another none of it is for [`PAUSE`].
const ASKS_OF_ONE: usize = 10;
const ASKS: usize = 15;
const ASKS_TIME: Duration = Duration::from_secs(600);
const MOST_REFUSED: u32 = 3;
const PAUSE: Duration = Duration::from_secs(300);
/// How long the same message again is the same one, longer when nobody knows whether it went, and the
/// most remembered: past it none is taken.
const REMEMBERED: Duration = Duration::from_secs(1800);
const UNSURE_REMEMBERED: Duration = Duration::from_secs(8 * 3600);
const MOST_REMEMBERED: usize = 500;
/// How many may be sent to one chat in an hour, by one plugin and by all, and the pause between two.
const CHAT_HOUR_OF_ONE: usize = 15;
const CHAT_HOUR: usize = 20;
const CHAT_GAP: Duration = Duration::from_secs(3);
/// The most of that pause that is waited for in the turn, which is others' too.
const IN_TURN: Duration = Duration::from_millis(300);
/// How long a message waits for its turn to be sent.
const TURN: Duration = Duration::from_secs(10);
/// How many times it is tried while the plugins' list is in use.
const TRIES: u32 = 10;
/// How long Telemost may take to answer, in seconds.
const ANSWER_S: u64 = 20;

/// What became of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Became {
    /// The user has not said anything yet.
    Waits,
    /// It is on its way.
    Goes,
    /// Sent, at this time of the chat.
    Sent(u64),
    /// The user did not let it go, or took it to send it themselves.
    Refused,
    Taken,
    /// Not sent, and why: it may be tried again.
    Not(String),
    /// It went out and Telemost did not answer: nobody knows.
    Unsure,
}

impl Became {
    fn settled(&self) -> bool {
        !matches!(self, Self::Waits | Self::Goes)
    }
}

/// A message to send.
#[derive(Clone)]
struct Message {
    id: String,
    install: u64,
    generation: u64,
    /// The account, by its hash.
    owner: String,
    agent: ForAgent,
    /// What the agent calls itself.
    client: String,
    plugin: String,
    /// Telemost's ID of the chat, the plugin's, and its title.
    chat: String,
    seen: String,
    title: String,
    thread: Option<u64>,
    /// As it goes, and what of it the agent wrote.
    text: String,
    body: String,
    /// The grant it goes by.
    grant: u64,
    right: ChatRight,
}

impl Message {
    /// The same message again of the same account has the same key.
    fn key(&self) -> String {
        let key = serde_json::json!([self.owner, self.id, self.chat, self.thread, self.body]);
        sha256_hex(key.to_string().as_bytes())
    }
}

struct Waiting {
    number: u64,
    message: Message,
    until: Instant,
}

/// A message of the last while.
struct Remembered {
    key: String,
    at: Instant,
    tell: watch::Sender<Became>,
}

#[derive(Default)]
struct Inner {
    last: u64,
    waiting: VecDeque<Waiting>,
    remembered: VecDeque<Remembered>,
    /// When messages were put to the user, with their plugins.
    asks: VecDeque<(Instant, String)>,
    /// By plugin, how many were refused one after another, and until when none is put to the user.
    refused: BTreeMap<String, (u32, Option<Instant>)>,
    /// When messages went to each chat, with their plugins.
    chats: BTreeMap<String, VecDeque<(Instant, String)>>,
}

impl Inner {
    fn became(&mut self, key: &str, what: Became) {
        if let Some(r) = self.remembered.iter_mut().rev().find(|r| r.key == key) {
            // Remembered since it went, not since it was asked about.
            if what.settled() {
                r.at = Instant::now();
            }
            r.tell.send_replace(what);
        }
    }

    /// Those that waited too long wait no more, and what is old is forgotten.
    fn purge(&mut self, now: Instant, not_answered: &str) {
        let (late, rest): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|w| w.until <= now);
        self.waiting = rest;
        for w in late {
            self.became(&w.message.key(), Became::Not(not_answered.to_owned()));
        }
        self.remembered.retain(|r| {
            let age = now.duration_since(r.at);
            match &*r.tell.borrow() {
                Became::Waits | Became::Goes => true,
                // May be tried again; who waits for it has heard.
                Became::Not(_) => false,
                Became::Unsure => age < UNSURE_REMEMBERED,
                Became::Sent(_) | Became::Refused | Became::Taken => age < REMEMBERED,
            }
        });
    }

    /// Whether the user may be asked about one more of plugin `id` now, else why not.
    fn may_ask(&mut self, id: &str, now: Instant) -> Result<(), Pause> {
        match self.refused.get(id) {
            Some((_, Some(until))) if now < *until => return Err(Pause::Refused),
            Some((_, Some(_))) => {
                self.refused.remove(id);
            }
            _ => {}
        }
        let of_one = self.waiting.iter().filter(|w| w.message.id == id).count();
        if of_one >= MOST_OF_ONE || self.waiting.len() >= MOST_WAITING {
            return Err(Pause::Full);
        }
        match admit(&mut self.asks, id.to_owned(), now, ASKS_TIME, ASKS_OF_ONE, ASKS) {
            true => Ok(()),
            false => Err(Pause::Often),
        }
    }

    /// The user refused one of plugin `id`, or did not.
    fn answered(&mut self, id: &str, now: Instant, refused: bool) {
        if !refused {
            self.refused.remove(id);
            return;
        }
        let (times, paused) = self.refused.entry(id.to_owned()).or_default();
        *times += 1;
        if *times >= MOST_REFUSED {
            (*times, *paused) = (0, Some(now + PAUSE));
        }
    }

    /// How long until a message of plugin `id` may go to `chat`, or `None` when there were too many in an hour.
    fn wait_in(&self, id: &str, chat: &str, now: Instant) -> Option<Duration> {
        let hour = |t: &Instant| now.saturating_duration_since(*t) < Duration::from_secs(3600);
        let times: Vec<&(Instant, String)> = self
            .chats
            .get(chat)
            .into_iter()
            .flatten()
            .filter(|(t, _)| hour(t))
            .collect();
        let of_one = times.iter().filter(|(_, of)| of == id).count();
        if of_one >= CHAT_HOUR_OF_ONE || times.len() >= CHAT_HOUR {
            return None;
        }
        let next = times.last().map_or(now, |(t, _)| *t + CHAT_GAP);
        Some(next.saturating_duration_since(now))
    }

    /// Takes a place among the messages of `chat` for one of plugin `id`: how long to wait for it, or `None`
    /// when there were too many in an hour.
    fn room_in(&mut self, id: &str, chat: &str, now: Instant) -> Option<Duration> {
        let wait = self.wait_in(id, chat, now)?;
        self.chats.retain(|_, times| {
            times.retain(|(t, _)| now.saturating_duration_since(*t) < Duration::from_secs(3600));
            !times.is_empty()
        });
        let times = self.chats.entry(chat.to_owned()).or_default();
        times.push_back((now + wait, id.to_owned()));
        Some(wait)
    }
}

/// See the module.
#[derive(Default)]
pub(super) struct Sends(StdMutex<Inner>);

impl Sends {
    /// The session ended: nothing of it waits. What went is remembered, for the same account to sign in
    /// again (see [`Message::key`]), and the limits stay.
    pub(super) fn end(&self) {
        let mut inner = lock(&self.0);
        let over = Became::Not("the session ended".into());
        for w in std::mem::take(&mut inner.waiting) {
            inner.became(&w.message.key(), over.clone());
        }
        inner.remembered.retain(|r| !matches!(*r.tell.borrow(), Became::Not(_)));
    }

    /// Agent connection `number` is gone, with the messages it waits with; whether there were any.
    pub(super) fn agent_gone(&self, number: u64) -> bool {
        let mut inner = lock(&self.0);
        let (gone, rest): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut inner.waiting)
            .into_iter()
            .partition(|w| w.message.agent.number == number);
        inner.waiting = rest;
        for w in &gone {
            inner.became(&w.message.key(), Became::Not("the agent disconnected".into()));
        }
        !gone.is_empty()
    }
}

/// What goes before the messages of plugin `record`.
pub(super) fn prefix(record: &Record) -> &str {
    record.prefix.as_deref().unwrap_or(PREFIX)
}

/// Why `prefix` is not what may go before messages, in Russian and in English: it shows, whatever comes
/// after, as it is.
fn prefix_problem(prefix: &str) -> Option<(String, String)> {
    if prefix.chars().count() > MAX_PREFIX {
        return Some((
            format!("Начало сообщения длиннее {MAX_PREFIX} знаков"),
            format!("The prefix is over {MAX_PREFIX} characters"),
        ));
    }
    if mostik_plugin_api::text_problem(prefix, false).is_some() {
        return Some((
            "В начале сообщения не должно быть невидимых и необычных знаков и слов из букв разных алфавитов".into(),
            "The prefix cannot have invisible or unusual characters, or words that mix alphabets".into(),
        ));
    }
    if prefix.contains(|c| "*_~+`[]()<>@\\|/".contains(c)) || prefix.contains("  ") {
        return Some((
            "В начале сообщения не должно быть разметки, ссылок, скобок, @ и двух пробелов подряд".into(),
            "The prefix cannot have markup, links, brackets, @ or two spaces in a row".into(),
        ));
    }
    None
}

/// `body` with `prefix` before it: on its line, or on one of its own before what begins with a line of
/// its own kind (a code block, a list, a quote).
fn with_prefix(prefix: &str, body: &str) -> String {
    let first = body.lines().next().unwrap_or_default();
    let numbered = first
        .split_once(['.', ')'])
        .is_some_and(|(n, rest)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && rest.starts_with(' '));
    let own_line = first.starts_with("```") || first.starts_with(['>', '#']) || numbered || {
        let mut chars = first.chars();
        matches!(chars.next(), Some('-' | '*' | '+' | '•')) && chars.next() == Some(' ')
    };
    match (prefix.trim(), own_line) {
        ("", _) => body.to_owned(),
        (prefix, true) => format!("{prefix}\n{body}"),
        (prefix, false) => format!("{prefix} {body}"),
    }
}

/// Why `text`, the whole message, is not to go out by itself: what a draft is refused for, and mentions,
/// which would call people.
fn message_problem(text: &str) -> Option<String> {
    if let Some(problem) = own_words_problem(text) {
        return Some(problem);
    }
    // Outside code, whose sign here is none of a word's: a mention begins after anything but a letter or a
    // digit, marks of markup included.
    let outside = without_code(text, "`");
    let mut before = ' ';
    for (i, c) in outside.char_indices() {
        let next = outside[i + c.len_utf8()..].chars().next();
        if c == '@' && !before.is_alphanumeric() && next.is_some_and(|n| !n.is_whitespace()) {
            return Some("a mention (@…) notifies people: write the name without @".into());
        }
        before = c;
    }
    // Also in code: another client may not read code as this one does.
    if text.to_lowercase().contains("@all") {
        return Some("@all notifies everyone in the chat".into());
    }
    // What is far below what one sees first passes for not being there, and puts what begins it out of
    // sight.
    if text.contains("\n\n\n") {
        return Some("more than one blank line in a row".into());
    }
    (mostik_core::split::utf16_len(text) > mostik_core::split::MESSAGE_LIMIT)
        .then(|| format!("over {} characters with the prefix", mostik_core::split::MESSAGE_LIMIT))
}

/// Whether `text` has what a client may show as a link, and so fetch a preview of: an address with
/// `://`, `//` or `www.`, a link defined apart (`[a]: …`), or a site's name or an IP address
/// (`example.com`, `data.evil.example`, `192.0.2.1`) but an e-mail's. In code too: another client may
/// not read it as this one does. A file's name (`report.pdf`) counts too: a client cannot tell it.
fn link_like(text: &str) -> bool {
    let lower = text.to_lowercase();
    let slashes = lower
        .match_indices("//")
        .any(|(at, _)| lower[at + 2..].chars().next().is_some_and(char::is_alphanumeric));
    if slashes || lower.contains("://") || lower.contains("www.") || lower.contains("]:") {
        return true;
    }
    let part = |c: char| {
        c.is_alphanumeric()
            || mostik_plugin_api::combining(c)
            || mostik_plugin_api::delimiter_like(c)
            || c == '.'
            || c == '-'
    };
    let chars: Vec<char> = lower.chars().collect();
    let run_at = |from: usize| -> String { chars[from..].iter().take_while(|c| part(**c)).collect() };
    // Where the e-mail that begins at `from` ends, when a whole one does, from what parts words to what does: a
    // name that only touches an `@` is a site's still (`data.evil.example@x`, `data.evil.example@x.org@y`).
    let mail = |from: usize| -> Option<usize> {
        let before = from.checked_sub(1).map(|i| chars[i]);
        let name = chars[from..]
            .iter()
            .take_while(|c| part(**c) || "+_".contains(**c))
            .count();
        let at = from + name;
        let site = chars.get(at).filter(|c| **c == '@').map(|_| run_at(at + 1))?;
        let end = at + 1 + site.chars().count();
        let parts = |c: Option<char>, signs: &str| c.is_none_or(|c| c.is_whitespace() || signs.contains(c));
        let name: String = chars[from..at].iter().collect();
        (parts(before, "(<[\"'«“„:,;*_~`")
            && parts(chars.get(end).copied(), ")>]\"'»”“:,;!?*_~`")
            && mailbox(&name, site.strip_suffix('.').unwrap_or(&site)))
        .then_some(end)
    };
    // The runs of what a name is made of, but those of e-mails.
    let mut at = 0;
    while at < chars.len() {
        if !part(chars[at]) {
            at += 1;
            continue;
        }
        if let Some(end) = mail(at) {
            at = end;
            continue;
        }
        let run = run_at(at);
        if site_name(&run) {
            return true;
        }
        at += run.chars().count();
    }
    false
}

/// Whether `name@site` is an e-mail's address: the name of ASCII letters, digits and `+_-`, parted by single
/// dots, at most 64; the site of letters, digits and inner hyphens, parted so too, at most 253.
fn mailbox(name: &str, site: &str) -> bool {
    let word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || "+_-".contains(c));
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_alphanumeric() || c == '-')
    };
    name.len() <= 64 && name.split('.').all(word) && site.len() <= 253 && site.split('.').all(label) && site_name(site)
}

/// Whether a message of `body` by `right` would carry a link to whoever it leads to with nobody asked.
fn link_unasked(right: ChatRight, body: &str) -> bool {
    right != ChatRight::Ask && link_like(body)
}

/// Whether `run` (letters, digits, dots and hyphens) has a site's name or an IP address in it: two
/// parts or more, the last of two letters or more or in the international form (`example.com`,
/// `пример.рф`, `example.xn--p1ai`), or four numbers (`192.0.2.1`); not `т.е.`, `v2.0` or `e.g.`.
/// The full stops of other scripts part it as `.` beside ASCII letters or digits (`example。com`).
fn site_name(run: &str) -> bool {
    let chars: Vec<char> = run.chars().collect();
    let ascii_beside = |i: usize| {
        let near = |j: Option<usize>| j.and_then(|j| chars.get(j)).is_some_and(|c| c.is_ascii_alphanumeric());
        near(i.checked_sub(1)) || near(Some(i + 1))
    };
    let host: String = chars
        .iter()
        .enumerate()
        .map(|(i, &c)| match c {
            '\u{3002}' | '\u{FF61}' | '\u{FF0E}' if ascii_beside(i) => '.',
            c => c,
        })
        .collect();
    // Each part between two dots in a row on its own (`note..example.org`).
    host.split("..").any(|piece| {
        let labels: Vec<&str> = piece.trim_matches(['.', '-']).split('.').collect();
        let top = labels.last().copied().unwrap_or_default();
        let named = top.chars().count() >= 2 && (top.chars().all(char::is_alphabetic) || top.starts_with("xn--"));
        let ip = labels.len() == 4
            && labels
                .iter()
                .all(|l| !l.is_empty() && l.len() <= 3 && l.chars().all(|c| c.is_ascii_digit()));
        labels.len() >= 2 && labels.iter().all(|l| !l.is_empty()) && (named || ip)
    })
}

/// Why the message may not go now, when it may not.
fn stops(app: &AppHandle, m: &Message) -> Option<&'static str> {
    let state = app.state::<AppState>();
    let why = stops_by(app, &lock(&state.plugins.inner), m);
    // Nor when another Mostik may have the plugins now (the lock file was replaced).
    why.or_else(|| (!super::still_held(app)).then_some("another Mostik may be using this data directory"))
}

fn stops_by(app: &AppHandle, inner: &super::Inner, m: &Message) -> Option<&'static str> {
    let state = app.state::<AppState>();
    if let Err(why) = super::going(&state, inner, &m.id, m.install, m.generation, Some(&m.agent)) {
        return Some(why);
    }
    if inner.account != Some(m.generation) {
        return Some("the account is unknown");
    }
    // By the right it was taken under, while that is the one that counts: not one given since, nor when
    // the user is to be asked now.
    let by = inner.writing(&m.id, m.generation, m.install, &m.seen);
    by.is_none_or(|g| g.number != m.grant)
        .then_some("the plugin is not allowed to write in this chat now, or not this way")
}

/// The messages that wait for the user's word and may still go, for the page.
pub(super) fn waiting(app: &AppHandle) -> Vec<Outgoing> {
    let state = app.state::<AppState>();
    let all: Vec<(u64, Message)> = {
        let mut inner = lock(&state.plugins.sends.0);
        inner.purge(Instant::now(), &not_answered(app));
        inner.waiting.iter().map(|w| (w.number, w.message.clone())).collect()
    };
    // What cannot go any more takes no place from what can.
    let (gone, all): (Vec<_>, Vec<_>) = all
        .into_iter()
        .map(|(number, m)| (stops(app, &m), number, m))
        .partition(|(why, ..)| why.is_some());
    if !gone.is_empty() {
        let mut inner = lock(&state.plugins.sends.0);
        for (why, number, m) in gone {
            // Not one the user answered about meanwhile.
            if let Some(at) = inner.waiting.iter().position(|w| w.number == number) {
                inner.waiting.remove(at);
                inner.became(&m.key(), Became::Not(why.unwrap_or_default().to_owned()));
            }
        }
    }
    all.into_iter()
        .map(|(_, number, m)| (number, m))
        .map(|(number, m)| Outgoing {
            number,
            plugin_id: m.id,
            plugin: m.plugin,
            install: m.install,
            client: m.client,
            chat_id: ChatId(m.chat),
            title: m.title,
            thread: m.thread,
            text: m.text,
            body: m.body,
        })
        .collect()
}

/// What a plugin's tool answered with.
pub(super) struct Wanted {
    pub chat: String,
    pub thread: Option<u64>,
    pub text: String,
}

/// Whose call it is.
pub(super) struct Caller<'a> {
    pub id: &'a str,
    pub install: u64,
    pub generation: u64,
    pub agent: &'a ForAgent,
    pub manifest: &'a Manifest,
    pub tool: &'a ToolDecl,
    pub until: Instant,
}

/// Carries out what a tool that writes answered with: what the agent is told.
pub(super) async fn carry_out(app: &AppHandle, caller: Caller<'_>, wanted: Wanted) -> Result<String, String> {
    if let Some(why) = super::stopped(app, caller.id, caller.install, caller.generation, Some(caller.agent)) {
        return Err(why.into());
    }
    let text = mostik_plugin_host::checked_message(caller.manifest, caller.tool, &wanted.text)?;
    let text = text.trim_matches('\n').to_owned();
    match caller.tool.writes {
        Some(Writes::Draft) => draft(app, &caller, wanted, text),
        Some(Writes::Message) => {
            let said = send(app, &caller, wanted, text).await;
            if said.is_err() {
                changed(app);
            }
            said
        }
        None => Err("the tool is not declared as one that writes".into()),
    }
}

fn no_right(app: &AppHandle, name: &str) -> String {
    t(
        app,
        format!(
            "Писать в этот чат нельзя. Попросите пользователя разрешить отправку в «Настройки» > «Плагины» > \
             «{name}» > «Доступ к чатам»."
        ),
        format!(
            "Writing in this chat is not allowed. Ask the user to allow sending in Preferences > Plugins > “{name}” > \
             Chat access."
        ),
    )
}

/// Offers the text above the message field of its chat.
fn draft(app: &AppHandle, caller: &Caller<'_>, wanted: Wanted, text: String) -> Result<String, String> {
    if let Some(problem) = own_words_problem(&text) {
        return Err(format!("the text: {problem}"));
    }
    let chat = super::agents::granted_chat(app, caller.id, caller.install, caller.generation, &wanted.chat);
    let chat = chat.ok_or("the chat is not granted")?;
    target_chat(&chat, wanted.thread)?;
    let event = PluginEvent::Draft {
        plugin_id: caller.id.to_owned(),
        install: caller.install,
        plugin: caller.manifest.name.clone(),
        chat_id: ChatId(chat.clone()),
        thread: wanted.thread,
        text,
    };
    let _ = app.emit(PLUGINS_EVENT, event);
    audit_in(app, caller.generation, caller.id, "draft", Some(&chat), "ok");
    Ok(t(
        app,
        "Черновик предложен над полем ввода этого чата. Ничего не отправлено: пользователь вставит его и отправит сам \
         или нет. Узнать, что он сделал, нельзя."
            .into(),
        "The draft is shown above the message field of that chat. Nothing was sent: the user may insert and send it \
         themselves. There is no way to know what they did."
            .into(),
    ))
}

/// Sends the message, once the user agrees where that is asked.
async fn send(app: &AppHandle, caller: &Caller<'_>, wanted: Wanted, body: String) -> Result<String, String> {
    let state = app.state::<AppState>();
    // Whoever is signed in, connected now or not: what became of a message is told also while it is not.
    let signed_in = state.live.lock().await.clone();
    let Some(owner) = signed_in.map(|live| super::owner_of(&live.me.0)) else {
        return said_not(app, not_connected(app));
    };
    let message = {
        let inner = lock(&state.plugins.inner);
        let name = caller.manifest.name.clone();
        let e = inner
            .current(caller.id, caller.install)
            .filter(|e| e.record.permissions.contains(&Permission::SendMessages))
            .ok_or("the plugin was turned off, removed or changed")?;
        let Some(grant) = inner.writing(caller.id, caller.generation, caller.install, &wanted.chat) else {
            drop(inner);
            return Err(no_right(app, &name));
        };
        Message {
            id: caller.id.to_owned(),
            install: caller.install,
            generation: caller.generation,
            owner,
            agent: caller.agent.clone(),
            client: state.plugins.agents.client(caller.agent.number).unwrap_or_default(),
            plugin: name,
            chat: grant.chat.clone(),
            seen: grant.seen_as.clone(),
            title: grant.title.clone(),
            thread: wanted.thread,
            text: with_prefix(prefix(&e.record), &body),
            body,
            grant: grant.number,
            right: grant.right,
        }
    };
    let denied = |why: String| {
        audit_in(app, caller.generation, caller.id, "send", Some(&message.chat), "denied");
        Err(why)
    };
    if let Some(problem) = message_problem(&message.text) {
        return denied(format!("the text: {problem}"));
    }
    // A link in a message no one sees before it goes would carry what the agent puts in it to whoever
    // the link leads to, by the preview a client or the server fetches (#113).
    if link_unasked(message.right, &message.body) {
        return denied(
            "the text: a link or a site's name; a message that goes without asking has none (write it where the \
             user is asked first)"
                .into(),
        );
    }
    if let Err(why) = target_chat(&message.chat, message.thread) {
        return denied(why);
    }
    let key = message.key();
    let mut asked = false;
    let mut became = {
        let now = Instant::now();
        let mut inner = lock(&state.plugins.sends.0);
        inner.purge(now, &not_answered(app));
        // The same message again is the same one, unless it was not sent.
        let same = inner
            .remembered
            .iter()
            .rev()
            .find(|r| r.key == key && !matches!(*r.tell.borrow(), Became::Not(_)))
            .map(|r| r.tell.subscribe());
        match same {
            Some(became) => became,
            None => {
                if inner.remembered.len() >= MOST_REMEMBERED {
                    drop(inner);
                    return denied(pause_text(app, Pause::Often));
                }
                let asks = message.right == ChatRight::Ask;
                if asks && let Err(pause) = inner.may_ask(&message.id, now) {
                    drop(inner);
                    return denied(pause_text(app, pause));
                }
                inner.remembered.retain(|r| r.key != key);
                let (tell, became) = watch::channel(if asks { Became::Waits } else { Became::Goes });
                inner.remembered.push_back(Remembered { key, at: now, tell });
                if asks {
                    inner.last += 1;
                    let number = inner.last;
                    inner.waiting.push_back(Waiting {
                        number,
                        message: message.clone(),
                        until: now + WAITS,
                    });
                    asked = true;
                } else {
                    // Apart from the call: what is on its way is not given up half-way with it.
                    let (app, message) = (app.clone(), message.clone());
                    tauri::async_runtime::spawn(async move {
                        let became = transmit(&app, &message).await;
                        if matches!(became, Became::Sent(_)) {
                            let event = PluginEvent::Sent {
                                plugin: message.plugin.clone(),
                                client: message.client.clone(),
                                title: message.title.clone(),
                            };
                            let _ = app.emit(PLUGINS_EVENT, event);
                        }
                        let state = app.state::<AppState>();
                        lock(&state.plugins.sends.0).became(&message.key(), became);
                    });
                }
                became
            }
        }
    };
    if asked {
        pending::asked(app, false);
    }
    let what = pending::answer(&mut became, caller.agent, caller.until, Became::settled, || {
        if asked {
            withdraw(app, &message.key());
        }
    })
    .await;
    said(app, &message, what)
}

/// The agent gave up on the message it waits with: nobody is asked about it any more.
fn withdraw(app: &AppHandle, key: &str) {
    let state = app.state::<AppState>();
    let any = {
        let mut inner = lock(&state.plugins.sends.0);
        let before = inner.waiting.len();
        inner.waiting.retain(|w| w.message.key() != key);
        let any = inner.waiting.len() != before;
        if any {
            inner.became(key, Became::Not("the agent gave up on it".into()));
        }
        any
    };
    if any {
        changed(app);
    }
}

fn pause_text(app: &AppHandle, pause: Pause) -> String {
    match pause {
        Pause::Refused => t(
            app,
            "Пользователь несколько раз подряд не дал отправить, поэтому Мостик пока не спрашивает. Не отправляйте, \
             спросите пользователя, чего он хочет."
                .into(),
            "The user refused several messages in a row, so Mostik is not asking for now. Do not send: ask the user \
             what they want."
                .into(),
        ),
        Pause::Full => t(
            app,
            "Другие сообщения уже ждут ответа пользователя: дождитесь его.".into(),
            "Other messages are already waiting for the user's answer: wait for it.".into(),
        ),
        Pause::Often => t(
            app,
            "Слишком много сообщений на подтверждение: повторите через несколько минут.".into(),
            "Too many messages to confirm: try again in a few minutes.".into(),
        ),
    }
}

fn said_not(app: &AppHandle, why: String) -> Result<String, String> {
    Err(t(app, format!("Не отправлено: {why}"), format!("Not sent: {why}")))
}

pub(super) fn not_connected(app: &AppHandle) -> String {
    t(
        app,
        "Мостик сейчас не подключён к Телемосту: повторите позже".into(),
        "Mostik is not connected to Telemost: try again later".into(),
    )
}

/// What the agent is told of what became of the message.
fn said(app: &AppHandle, m: &Message, became: Became) -> Result<String, String> {
    match became {
        Became::Sent(ts) => {
            let (seen, thread) = (&m.seen, m.thread.map(|t| format!("{t}.")).unwrap_or_default());
            Ok(t(
                app,
                format!("Отправлено. Ссылка на сообщение: [{seen}:{thread}{ts}]. Второй раз не отправляйте."),
                format!("Sent. Message ref: [{seen}:{thread}{ts}]. Do not send it again."),
            ))
        }
        Became::Waits => Ok(t(
            app,
            "Ещё НЕ отправлено: сообщение ждёт ответа пользователя в окне Мостика (до 10 минут). Не пишите то же самое \
             другими словами. Чтобы узнать результат, вызовите снова с тем же текстом: второй раз оно не уйдёт."
                .into(),
            "NOT sent yet: the message is waiting for the user's answer in Mostik's window (up to 10 minutes). Do not \
             rephrase it. To learn the outcome, call again with the same text: it will not be sent twice."
                .into(),
        )),
        Became::Goes => Ok(t(
            app,
            "Отправляется. Чтобы узнать результат, вызовите снова с тем же текстом: второй раз оно не уйдёт.".into(),
            "Sending. To learn the outcome, call again with the same text: it will not be sent twice.".into(),
        )),
        Became::Taken => Ok(t(
            app,
            "Пользователь взял текст, чтобы поправить и отправить сам. Не отправляйте его.".into(),
            "The user took the text to edit and send it themselves. Do not send it.".into(),
        )),
        Became::Refused => Err(t(
            app,
            "Пользователь не дал отправить это сообщение. Не отправляйте его другими словами: спросите, что изменить."
                .into(),
            "The user refused this message. Do not rephrase and resend it: ask what to change.".into(),
        )),
        Became::Not(why) => said_not(app, why),
        Became::Unsure => Err(t(
            app,
            "НЕИЗВЕСТНО, ушло ли сообщение: Телемост не ответил. Не отправляйте его снова: проверьте чат или спросите \
             пользователя."
                .into(),
            "UNKNOWN whether the message was sent: Telemost did not answer. Do not send it again: check the chat or ask \
             the user."
                .into(),
        )),
    }
}

/// Sends `m`, checked anew.
async fn transmit(app: &AppHandle, m: &Message) -> Became {
    let became = transmit_once(app, m).await;
    let outcome = match became {
        Became::Sent(_) => "ok",
        Became::Unsure => "failed",
        _ => "denied",
    };
    audit_in(app, m.generation, &m.id, "send", Some(&m.chat), outcome);
    became
}

async fn transmit_once(app: &AppHandle, m: &Message) -> Became {
    let state = app.state::<AppState>();
    loop {
        if let Some(why) = stops(app, m) {
            return Became::Not(why.to_owned());
        }
        // What the chat has no room for takes nothing of the requests, and the time between two messages to it
        // is waited for before the turn, which is others' too.
        let wait = lock(&state.plugins.sends.0).wait_in(&m.id, &m.chat, Instant::now());
        match wait {
            None => return many(app),
            Some(wait) if wait > IN_TURN => tokio::time::sleep(wait).await,
            Some(_) => {
                if let Some(became) = attempt(app, m).await {
                    return became;
                }
            }
        }
    }
}

/// Sends `m` in its turn; nothing when another message to its chat went first and it waits again.
async fn attempt(app: &AppHandle, m: &Message) -> Option<Became> {
    let state = app.state::<AppState>();
    let not = |why: &str| Became::Not(why.to_owned());
    let unavailable = || Became::Not(not_connected(app));
    let Ok(live) = live(&state).await else {
        return Some(unavailable());
    };
    let target = match target_chat(&m.chat, m.thread) {
        Ok(target) => target,
        Err(why) => return Some(Became::Not(why)),
    };
    let Some(sub) = live.xiva.wait_subscription(Duration::from_secs(5)).await else {
        return Some(unavailable());
    };
    if live.xiva.is_closed() {
        return Some(unavailable());
    }
    let Ok(dir) = dir(app) else {
        return Some(not("no data directory"));
    };
    let message = wire::plain_text(&target, &request_id(), &m.text);
    let request = PushRequest::new(&sub, &live.user_agent, message).with_origin(live.service_id.as_deref());
    let began = Arc::new(AtomicBool::new(false));
    let begins = began.clone();
    let going = async {
        // In its turn: what waits for it before does not come at once after. There is little to wait for here.
        let room = lock(&state.plugins.sends.0).room_in(&m.id, &m.chat, Instant::now());
        let Some(wait) = room else {
            return (Ended::CutShort, many(app));
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
            if let Some(why) = stops(app, m) {
                return (Ended::CutShort, not(why));
            }
        }
        // Looked at again once the socket is free for it, which may take a while: from here on it may have
        // gone, whatever comes back. The socket does not wait for the plugins' list, whose changes may
        // take long to be written.
        let goes = || {
            let goes = match state.plugins.inner.try_lock() {
                Ok(inner) => stops_by(app, &inner, m).is_none(),
                Err(TryLockError::Poisoned(e)) => stops_by(app, &e.into_inner(), m).is_none(),
                Err(TryLockError::WouldBlock) => false,
            };
            begins.store(goes, Ordering::Relaxed);
            goes
        };
        let mut tries = 0;
        let answered = loop {
            let answered = live.xiva.call_while("push", &request, ANSWER_S, goes).await;
            tries += 1;
            // Busy for a moment.
            let again = matches!(answered, Err(XivaError::Withdrawn)) && tries < TRIES && stops(app, m).is_none();
            if !again {
                break answered;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        match answered {
            Err(XivaError::Withdrawn) => (
                Ended::CutShort,
                not(stops(app, m).unwrap_or("the plugins were being changed, try again")),
            ),
            // It did not come to be sent.
            Err(_) if !begins.load(Ordering::Relaxed) => (Ended::CutShort, unavailable()),
            Ok(answer) => match rejection(&answer) {
                Some(why) if refused_for_sure(&answer) => (refusal_ended(&answer), Became::Not(why)),
                Some(_) => (Ended::Failed, Became::Unsure),
                None => match sent_from_reply(&answer) {
                    Ok(sent) => (Ended::Answered, Became::Sent(sent.ts)),
                    Err(_) => (Ended::Failed, Became::Unsure),
                },
            },
            Err(_) => (Ended::Failed, Became::Unsure),
        }
    };
    let soon = || {
        let wait = lock(&state.plugins.sends.0).wait_in(&m.id, &m.chat, Instant::now());
        wait.is_none_or(|wait| wait <= IN_TURN)
    };
    let goes_on = || stops(app, m).is_none() && soon();
    let gate = &state.plugins.gate;
    let asker = super::gate::Asker {
        message: true,
        ..state.plugins.asker(&m.id)
    };
    let passed = gate
        .pass(
            &dir,
            asker,
            TURN,
            mostik_yandex::web::WebClient::throttled,
            goes_on,
            going,
        )
        .await;
    Some(match passed {
        Ok(became) => became,
        Err(_) if began.load(Ordering::Relaxed) => Became::Unsure,
        Err(Refused::Over) => not(stops(app, m)?),
        Err(refused @ Refused::Wait(_)) => Became::Not(refused.to_string()),
    })
}

fn many(app: &AppHandle) -> Became {
    Became::Not(t(
        app,
        "слишком много сообщений в этот чат за час".into(),
        "too many messages to this chat this hour".into(),
    ))
}

/// Whether a refused push surely did not go: its status is as gRPC's, and of a server in trouble (a
/// deadline, an inner error) it may have.
fn refused_for_sure(answer: &Value) -> bool {
    let details = answer.get("Details").and_then(Value::as_str).unwrap_or_default();
    let status = answer.get("Status").and_then(Value::as_u64);
    details.starts_with("message too big") || matches!(status, Some(3 | 5 | 7 | 8 | 9 | 16 | 429))
}

/// What a refused push says of Telemost: its status is as gRPC's, 8 is "too much".
fn refusal_ended(answer: &Value) -> Ended {
    match answer.get("Status").and_then(Value::as_u64) {
        Some(8 | 429) => Ended::TooMany(None),
        _ => Ended::Answered,
    }
}

/// The user's word about the message an agent wrote. In the page, as the user's own messages are sent from
/// it: a window of the system would guard nothing the page cannot do with the app's commands.
#[tauri::command]
pub async fn answer_outgoing(
    app: AppHandle,
    args: Args<cmd::AnswerOutgoing>,
) -> Result<Out<cmd::AnswerOutgoing>, String> {
    let OutgoingArgs { number, answer } = args;
    let state = app.state::<AppState>();
    let message = {
        let now = Instant::now();
        let mut inner = lock(&state.plugins.sends.0);
        inner.purge(now, &not_answered(&app));
        let at = inner.waiting.iter().position(|w| w.number == number);
        let Some(w) = at.and_then(|at| inner.waiting.remove(at)) else {
            drop(inner);
            changed(&app);
            return Err(t(
                &app,
                "Это сообщение больше не ждёт ответа: агент отключился, передумал или прошло 10 минут".into(),
                "This message is no longer waiting: the agent disconnected, gave up, or 10 minutes passed".into(),
            ));
        };
        inner.answered(&w.message.id, now, answer == OutgoingAnswer::Drop);
        let became = match answer {
            OutgoingAnswer::Send => Became::Goes,
            OutgoingAnswer::Take => Became::Taken,
            OutgoingAnswer::Drop => Became::Refused,
        };
        inner.became(&w.message.key(), became);
        w.message
    };
    if answer != OutgoingAnswer::Send {
        audit_in(
            &app,
            message.generation,
            &message.id,
            "send",
            Some(&message.chat),
            "cancelled",
        );
        return Ok(changed(&app));
    }
    // The window closes at once; what becomes of the message comes after.
    changed(&app);
    let became = transmit(&app, &message).await;
    lock(&state.plugins.sends.0).became(&message.key(), became.clone());
    match became {
        Became::Not(why) => Err(t(
            &app,
            format!("Сообщение агента не отправлено: {why}"),
            format!("The agent's message was not sent: {why}"),
        )),
        Became::Unsure => Err(t(
            &app,
            "Неизвестно, ушло ли сообщение агента: Телемост не ответил. Посмотрите в чате.".into(),
            "Unknown whether the agent's message was sent: Telemost did not answer. Check the chat.".into(),
        )),
        _ => Ok(snapshot(&app)),
    }
}

/// Sets what goes before each message a plugin sends.
#[tauri::command]
pub async fn set_plugin_prefix(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SetPluginPrefix>,
) -> Result<Out<cmd::SetPluginPrefix>, String> {
    let PluginPrefixArgs { id, prefix } = args;
    refuse_in_safe_mode(&app)?;
    ensure_loaded(&app).await;
    let prefix = prefix.trim().to_owned();
    if let Some((ru, en)) = prefix_problem(&prefix) {
        return Err(t(&app, ru, en));
    }
    let generation = state.session.current();
    let one = super::one_at_a_time(&app, &state)?;
    let (name, install, before, account) = {
        let inner = lock(&state.plugins.inner);
        let e = inner
            .entry(&id)
            .filter(|e| e.record.enabled && e.record.permissions.contains(&Permission::SendMessages))
            .ok_or("the plugin is off")?;
        let name = e.record.name_in(super::lang(&app)).to_owned();
        let before = super::sends::prefix(&e.record).to_owned();
        (name, e.record.install, before, inner.account)
    };
    if before == prefix {
        return Ok(snapshot(&app));
    }
    // The page does not decide how people tell an agent's messages from the user's.
    let title = t(
        &app,
        "Изменить начало сообщений?".into(),
        "Change the message prefix?".into(),
    );
    let message = if prefix.is_empty() {
        t(
            &app,
            format!(
                "⚠ Сообщения, которые агенты отправят через «{name}», будут начинаться сразу с текста: собеседники не \
                 отличат их от ваших. Сейчас они начинаются с «{before}»."
            ),
            format!(
                "⚠ Messages agents send through “{name}” will have no prefix: people cannot tell them from yours. Now \
                 they begin with “{before}”."
            ),
        )
    } else {
        t(
            &app,
            format!(
                "Сообщения, которые агенты отправят через «{name}», будут начинаться с «{prefix}» вместо «{before}»."
            ),
            format!("Messages agents send through “{name}” will begin with “{prefix}” instead of “{before}”."),
        )
    };
    let ok = t(&app, "Изменить".into(), "Change".into());
    let keep = t(&app, "Не менять".into(), "Keep".into());
    if !super::confirm(&app, title, message, keep, ok).await {
        return Ok(snapshot(&app));
    }
    {
        let mut inner = lock(&state.plugins.inner);
        inner.problem_refuses(&app)?;
        // Nor of another session: signing in to another account sets it back.
        if !state.session.is_current(generation) || inner.account != account {
            return Err("the session ended".into());
        }
        let e = inner.current(&id, install).ok_or("the plugin is off")?;
        let mut record = e.record.clone();
        record.prefix = Some(prefix.clone());
        let records = records_with(&inner, &id, record);
        save_records(&app, &mut inner, records, None)?;
        if let Some(e) = inner.plugins.iter_mut().find(|e| e.record.id == id) {
            e.record.prefix = Some(prefix);
        }
    }
    drop(one);
    audit_in(&app, generation, &id, "prefix", None, "ok");
    Ok(changed(&app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prefix_goes_first_whatever_the_text() {
        assert_eq!(with_prefix("AI:", "Hello"), "AI: Hello");
        assert_eq!(with_prefix("AI:", "One\n\nTwo"), "AI: One\n\nTwo");
        for body in [
            "```\ncode\n```",
            "> quote",
            "- item\n- item",
            "* item",
            "1. first",
            "12) twelfth",
            "# head",
        ] {
            assert_eq!(with_prefix("AI:", body), format!("AI:\n{body}"));
        }
        for body in ["-5 degrees", "*bold*", "1.5 million", "2026. A year"] {
            let text = with_prefix("AI:", body);
            assert!(text.starts_with("AI:"), "{text}");
        }
        assert_eq!(with_prefix("", "Hello"), "Hello");
        assert_eq!(with_prefix(" ", "Hello"), "Hello");
    }

    #[test]
    fn a_prefix_shows_as_it_is() {
        for good in ["", "AI:", "🤖", "ИИ-агент:", "Bot, from Ivan:"] {
            assert_eq!(prefix_problem(good), None, "{good}");
        }
        let long = "x".repeat(MAX_PREFIX + 1);
        for bad in [
            "**AI**",
            "[AI](x)",
            "@all",
            "a\nb",
            "hid\u{200B}den",
            "a  b",
            "http://x",
            long.as_str(),
        ] {
            assert!(prefix_problem(bad).is_some(), "{bad:?}");
        }
    }

    /// A message that goes without asking carries no link (#113).
    #[test]
    fn links_and_site_names_are_told() {
        for link in [
            "see https://example.com/a?b=1",
            "HTTP://X",
            "www.example",
            "open example.com/?q=secret",
            "data.evil.example",
            "сайт пример.рф",
            "**evil.example**",
            "`evil.example`",
            "example\u{3002}com",
            "192.0.2.1:8080/report",
            "example.xn--p1ai/report",
            "note..example.org/report",
            "//user@example.org/report",
            "//example.org",
            "[note]\n\n[note]: https&#58;//example&#46;org",
            "report.pdf",
            "see secret-data.evil.example@x",
            "evil.example@",
            "evil.example@ x.org",
            "evil.example@x@y",
            "evil.example@x.org@y",
            "a@evil.example@x.org",
            "evil.example@x.org/path",
            "/evil.example@x.org",
            "a=evil.example@x.org",
            "secret..evil.example@x.org",
            ".evil.example@x.org",
            "evil.example.@x.org",
            "evil.example@x..org",
            "evil.example@-x.org",
            "данные.пример.рф@x.org",
            "(@evil.example",
        ] {
            assert!(link_like(link), "{link}");
            assert!(link_unasked(ChatRight::Send, link) && !link_unasked(ChatRight::Ask, link));
        }
        for text in [
            "Hello, Anna.",
            "т.е. всё, т.д.",
            "Version 2.0 is out.",
            "e.g. this",
            "Mail a@b.com",
            "Mail jane.doe@example.org",
            "jane.doe@example.org, bob@example.org",
            "Mail jane.doe@example.org.",
            "Mail (jane.doe+news@example.org).",
            "«jane_doe@example.org»: ask there",
            "a.b",
            "3.14",
            "end. Next",
            "你好\u{3002}世界",
            "// a comment",
        ] {
            assert!(!link_like(text), "{text}");
        }
    }

    #[test]
    fn a_message_calls_nobody_and_hides_nothing() {
        for good in [
            "AI: Hello, Anna. Mail a@b.com or me@x.y.",
            "AI:\n```\n@Override\nvoid f()\n```",
            "AI: see https://example.com/a?b=1",
            "AI: @ the end",
        ] {
            assert_eq!(message_problem(good), None, "{good}");
        }
        for bad in [
            "AI: @all look",
            "AI: @Anna look",
            "AI: (@dev)",
            "AI:\n```\n@ALL\n```",
            "AI: @3f2a0001-0000-4000-8000-000000000001",
            "AI: two  spaces",
            "AI: ** **",
            "AI: __@Anna__",
            "AI: _@Anna",
            "AI: `x`@Anna",
            "AI: @⚠️|Test",
            "AI: one\n\n\n\ntwo",
            "AI:\n```\na\n\n\nb\n```",
        ] {
            assert!(message_problem(bad).is_some(), "{bad}");
        }
        // One message, never several.
        assert!(message_problem(&format!("AI: {}", "я".repeat(4092))).is_none());
        assert!(message_problem(&format!("AI: {}", "я".repeat(4093))).is_some());
        assert!(message_problem(&format!("AI: {}", "🙂".repeat(2047))).is_some());
    }

    #[test]
    fn the_user_is_asked_about_few() {
        let mut inner = Inner::default();
        let now = Instant::now();
        for _ in 0..ASKS_OF_ONE {
            assert_eq!(inner.may_ask("a", now), Ok(()));
        }
        // Of one plugin there are fewer than of all: another may still ask.
        assert_eq!(inner.may_ask("a", now), Err(Pause::Often));
        for _ in ASKS_OF_ONE..ASKS {
            assert_eq!(inner.may_ask("b", now), Ok(()));
        }
        assert_eq!(inner.may_ask("b", now), Err(Pause::Often));
        let later = now + ASKS_TIME + Duration::from_secs(1);
        assert_eq!(inner.may_ask("a", later), Ok(()));
        // Refused several times one after another: none for a while, of that plugin alone.
        for _ in 0..MOST_REFUSED {
            inner.answered("a", later, true);
        }
        assert_eq!(inner.may_ask("a", later), Err(Pause::Refused));
        assert_eq!(inner.may_ask("b", later), Ok(()));
        assert_eq!(inner.may_ask("a", later + PAUSE), Ok(()));
        inner.answered("a", later, true);
        inner.answered("a", later, false);
        inner.answered("a", later, true);
        assert_eq!(inner.refused["a"], (1, None));
    }

    #[test]
    fn one_plugin_s_messages_leave_room_for_another_s() {
        let mut inner = Inner::default();
        let now = Instant::now();
        let wait = |inner: &mut Inner, id: &str| {
            let message = Message {
                id: id.into(),
                ..message("hi", None)
            };
            inner.waiting.push_back(Waiting {
                number: 0,
                message,
                until: now + WAITS,
            });
        };
        for _ in 0..MOST_OF_ONE {
            assert_eq!(inner.may_ask("a", now), Ok(()));
            wait(&mut inner, "a");
        }
        assert_eq!(inner.may_ask("a", now), Err(Pause::Full));
        for _ in MOST_OF_ONE..MOST_WAITING {
            assert_eq!(inner.may_ask("b", now), Ok(()));
            wait(&mut inner, "b");
        }
        assert_eq!(inner.may_ask("b", now), Err(Pause::Full));
    }

    #[test]
    fn a_chat_gets_few_messages() {
        let mut inner = Inner::default();
        let now = Instant::now();
        assert_eq!(inner.wait_in("p", "a", now), Some(Duration::ZERO));
        assert_eq!(inner.room_in("p", "a", now), Some(Duration::ZERO));
        assert_eq!(inner.wait_in("p", "a", now), Some(CHAT_GAP));
        assert_eq!(inner.wait_in("p", "b", now), Some(Duration::ZERO));
        // Another at once waits for its time, and the next for its own.
        assert_eq!(inner.room_in("p", "a", now), Some(CHAT_GAP));
        assert_eq!(inner.room_in("p", "a", now), Some(CHAT_GAP * 2));
        assert_eq!(inner.room_in("p", "b", now), Some(Duration::ZERO));
        for _ in 3..CHAT_HOUR_OF_ONE {
            assert!(inner.room_in("p", "a", now + Duration::from_secs(60)).is_some());
        }
        assert_eq!(inner.room_in("p", "a", now + Duration::from_secs(120)), None);
        assert_eq!(inner.wait_in("p", "a", now + Duration::from_secs(120)), None);
        assert!(inner.wait_in("q", "a", now + Duration::from_secs(120)).is_some());
        // Another plugin's go there still, up to what a chat gets of all.
        for _ in CHAT_HOUR_OF_ONE..CHAT_HOUR {
            assert!(inner.room_in("q", "a", now + Duration::from_secs(120)).is_some());
        }
        assert_eq!(inner.room_in("q", "a", now + Duration::from_secs(180)), None);
        assert!(inner.room_in("p", "a", now + Duration::from_secs(3700)).is_some());
    }

    #[test]
    fn only_a_plain_refusal_says_a_message_did_not_go() {
        let answer = |status: u64, details: &str| serde_json::json!({ "Status": status, "Details": details });
        for status in [3, 5, 7, 8, 9, 16] {
            assert!(refused_for_sure(&answer(status, "no")), "{status}");
        }
        for status in [1, 2, 4, 10, 13, 14, 15] {
            assert!(!refused_for_sure(&answer(status, "no")), "{status}");
        }
        assert!(refused_for_sure(&answer(13, "message too big: 9000")));
    }

    #[test]
    fn refused_attempts_push_out_nothing() {
        let mut inner = Inner::default();
        let now = Instant::now();
        let add = |inner: &mut Inner, key: &str, what: Became| {
            inner.remembered.push_back(Remembered {
                key: key.into(),
                at: now,
                tell: watch::channel(what).0,
            });
        };
        add(&mut inner, "sent", Became::Sent(1));
        add(&mut inner, "unsure", Became::Unsure);
        add(&mut inner, "waits", Became::Waits);
        for i in 0..1000 {
            add(&mut inner, &i.to_string(), Became::Not("no".into()));
            inner.purge(now, "late");
        }
        assert_eq!(inner.remembered.len(), 3);
        inner.purge(now + REMEMBERED, "late");
        let left: Vec<&str> = inner.remembered.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(left, ["unsure", "waits"]);
        inner.purge(now + UNSURE_REMEMBERED, "late");
        assert_eq!(inner.remembered.len(), 1);
    }

    fn message(body: &str, thread: Option<u64>) -> Message {
        Message {
            id: "p".into(),
            install: 1,
            generation: 1,
            owner: "me".into(),
            agent: ForAgent {
                number: 5,
                cancelled: Arc::default(),
                tool: "send".into(),
                epoch: 0,
                told: vec![],
                read: std::collections::BTreeSet::new(),
            },
            client: "agent".into(),
            plugin: "P".into(),
            chat: "c".into(),
            seen: "s".into(),
            title: "C".into(),
            thread,
            text: format!("AI: {body}"),
            body: body.into(),
            grant: 1,
            right: ChatRight::Ask,
        }
    }

    #[test]
    fn the_same_message_is_one() {
        assert_eq!(message("a", None).key(), message("a", None).key());
        assert_ne!(message("a", None).key(), message("a", Some(1)).key());
        assert_ne!(message("a", None).key(), message("b", None).key());
        // Whatever was put before it.
        let other = Message {
            text: "Bot: a".into(),
            ..message("a", None)
        };
        assert_eq!(message("a", None).key(), other.key());
        // Another account's is another.
        let other = Message {
            owner: "another".into(),
            ..message("a", None)
        };
        assert_ne!(message("a", None).key(), other.key());
    }

    #[test]
    fn what_waits_goes_with_its_agent_its_session_and_its_time() {
        let sends = Sends::default();
        let wait = |until| {
            let m = message("a", None);
            let (tell, became) = watch::channel(Became::Waits);
            let mut inner = lock(&sends.0);
            inner.remembered.push_back(Remembered {
                key: m.key(),
                at: Instant::now(),
                tell,
            });
            inner.waiting.push_back(Waiting {
                number: 1,
                message: m,
                until,
            });
            became
        };
        let later = Instant::now() + WAITS;
        let became = wait(later);
        assert!(!sends.agent_gone(4) && sends.agent_gone(5));
        assert!(matches!(*became.borrow(), Became::Not(_)));
        lock(&sends.0).remembered.clear();
        let became = wait(later);
        lock(&sends.0).purge(later, "late");
        assert_eq!(*became.borrow(), Became::Not("late".into()));
        lock(&sends.0).remembered.clear();
        let became = wait(later);
        sends.end();
        assert!(became.borrow().settled() && lock(&sends.0).waiting.is_empty());
        assert!(lock(&sends.0).remembered.is_empty());
    }

    #[test]
    fn what_went_is_remembered_since_it_went_past_its_session() {
        let sends = Sends::default();
        // A second, not `WAITS`: on Windows the clock starts with the machine, and that of the CI is minutes old.
        let earlier = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .expect("the clock goes on");
        for (key, what) in [
            ("sent", Became::Sent(1)),
            ("unsure", Became::Unsure),
            ("not", Became::Not(String::new())),
        ] {
            let mut inner = lock(&sends.0);
            inner.remembered.push_back(Remembered {
                key: key.into(),
                at: earlier,
                tell: watch::channel(Became::Waits).0,
            });
            inner.became(key, what);
            assert!(inner.remembered.back().is_some_and(|r| r.at > earlier));
        }
        sends.end();
        let left: Vec<String> = lock(&sends.0).remembered.iter().map(|r| r.key.clone()).collect();
        assert_eq!(left, ["sent", "unsure"]);
    }
}
