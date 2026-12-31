//! What plugins read of Telemost: pages of a chat and of a thread, a search in some chats, and the
//! text of a file of a message. Every request goes through the [`Gate`](super::gate::Gate); what came
//! is kept for a short while, so the same page asked for again (by tools called at once, say) costs no
//! request. The grants are checked by the caller, before and after: nothing here decides who may read
//! what.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use mostik_core::{Attachment, AttachmentKind, Media, Message, User};
use mostik_plugin_api::{MemberView, MessageView, QuoteView, ReactionView, limits};
use mostik_yandex::convert;
use mostik_yandex::web::{WebClient, WebError};
use mostik_yandex::wire::HistoryRequest;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use super::gate::Ended;
use super::{MAX_FILES, READ_TIMEOUT, clean, clean_cut, dir, lock, message_view, one_line};
use crate::backend::{AppState, Live, live, rpc_ok};

/// How long what was read may be given again without asking Telemost. Short, though what the app
/// hears of a change in goes at once ([`Cache::changed`]): it does not hear of all.
const KEPT_FOR: Duration = Duration::from_secs(60);
const KEPT_PAGES: usize = 64;
/// The last changes heard of that are remembered, for what is on its way.
const CHANGES: usize = 256;
/// The most of it, in bytes of its texts.
const KEPT_BYTES: usize = 4 * 1024 * 1024;
/// How long the text of a file read is kept, and the most of such texts, in bytes: an agent reads a
/// long one part by part, a call after another.
const FILE_KEPT_FOR: Duration = Duration::from_secs(10 * 60);
const FILE_KEPT_BYTES: usize = 8 * 1024 * 1024;
const FILES_KEPT: usize = 64;

/// The least time a run has left for a request to be made: one cut short is spent for nothing.
const LEAST_LEFT: Duration = Duration::from_millis(1500);

/// The most messages one search request asks for in an organization (for the user's hints alone), and in
/// one chat.
const ORG_FOUND: u32 = 100;
const CHAT_FOUND: u32 = 20;
/// The most messages forwarded in one that are read, and the longest of them.
const MAX_FORWARDED: usize = 10;
const MAX_INSIDE: usize = 2000;

/// A page to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    /// The latest messages of the chat before this time.
    Before(Option<u64>),
    /// The first messages of the chat after this time.
    After(u64),
    /// The latest replies of the thread under message `parent` before this time.
    Thread { parent: u64, before: Option<u64> },
}

/// What is asked of Telemost: one request.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    Page { chat: String, page: Page, limit: u16 },
    InChat { chat: String, query: String },
}

impl Asked {
    /// The chats it is about, by Telemost's IDs.
    fn chats(&self) -> Vec<&str> {
        match self {
            Asked::Page { chat, .. } | Asked::InChat { chat, .. } => vec![chat],
        }
    }
}

/// What a request brought, newest first, and whether there may be more: for a page, the time to read
/// on from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Got {
    messages: Vec<Read>,
    more: Option<u64>,
    /// Of a search of an organization, how many matches it gave in chats not searched. Never the plugin's.
    elsewhere: BTreeMap<String, u32>,
}

impl Got {
    fn bytes(&self) -> usize {
        let inside = |(_, q, _): &Inside| q.author.len() + q.text.len();
        self.messages
            .iter()
            .map(|m| {
                let names: usize = m.view.files.iter().map(String::len).sum();
                let files = names + m.files.iter().map(|a| a.file_id.len() + a.name.len()).sum::<usize>();
                let quoted: usize = m.quote.iter().chain(&m.forwarded).map(inside).sum();
                200 + m.view.text.len() + files + quoted
            })
            .sum()
    }
}

/// A message as read, its chat by Telemost's ID, what is inside it by the chats it is of, and its own
/// files as [`MessageView::files`] names them, one by one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Read {
    pub(super) view: MessageView,
    quote: Option<Inside>,
    forwarded: Vec<Inside>,
    files: Vec<Attachment>,
}

/// A message inside another: the chat it is of, when known, what the plugin gets of it, and whether its text
/// was cut for that.
type Inside = (Option<String>, QuoteView, bool);

impl Read {
    /// Telemost's ID of its chat.
    pub(super) fn chat(&self) -> &str {
        &self.view.chat
    }

    /// The message as the plugin gets it: its chat by the plugin's ID for it, what is inside it
    /// only of chats `granted` says the plugin reads. A quote of another chat is as a forward.
    pub(super) fn into_view(self, seen: &str, granted: impl Fn(&str) -> bool) -> MessageView {
        let Read {
            mut view,
            quote,
            forwarded,
            files: _,
        } = self;
        let own = std::mem::replace(&mut view.chat, seen.to_owned());
        let may = |origin: &Option<String>| origin.as_deref().is_some_and(|o| of_chat(o, &own) || granted(o));
        let hidden = || QuoteView::default();
        // Of one it does not read, not even that its text is long.
        match quote {
            Some((origin, q, cut)) if may(&origin) => {
                view.quote = Some(q);
                view.cut |= cut;
            }
            Some(_) => view.forwarded.push(hidden()),
            None => {}
        }
        for (origin, q, cut) in forwarded {
            match may(&origin) {
                true => {
                    view.forwarded.push(q);
                    view.cut |= cut;
                }
                false => view.forwarded.push(hidden()),
            }
        }
        view
    }
}

/// Whether chat `origin` is `chat` or one of its threads.
pub(super) fn of_chat(origin: &str, chat: &str) -> bool {
    origin == chat
        || origin
            .rsplit_once('_')
            .and_then(|(_, ts)| ts.parse().ok())
            .and_then(|ts| convert::thread_chat_id(chat, ts))
            .is_some_and(|thread| thread == origin)
}

/// The text of a file read for a plugin.
struct KeptFile {
    at: Instant,
    plugin: String,
    /// Its installation: one approved again, or another plugin by its ID, starts afresh.
    install: u64,
    generation: u64,
    me: String,
    /// Its chat, by Telemost's ID: a change there takes it away, as it does the pages.
    chat: String,
    file_id: String,
    text: Arc<FileText>,
}

/// Whose a kept file is: the plugin's installation, in a session and an account.
struct FileOf<'a> {
    plugin: &'a str,
    install: u64,
    generation: u64,
    me: &'a str,
}

/// The text of a file, cleaned as a message's, and how many characters it has.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct FileText {
    pub(super) text: String,
    pub(super) length: usize,
}

struct Kept {
    at: Instant,
    /// The plugin it was read for: how fast another gets the same would tell it what this one reads.
    plugin: String,
    /// Its installation: one approved again, or another plugin by its ID, starts afresh.
    install: u64,
    /// The session and the account it was read in.
    generation: u64,
    me: String,
    asked: Asked,
    got: Arc<Got>,
}

/// See the module.
#[derive(Default)]
pub(super) struct Cache(StdMutex<Pages>);

#[derive(Default)]
struct Pages {
    /// Counts the times everything went: what was asked for before is not kept after.
    epoch: u64,
    kept: VecDeque<Kept>,
    /// How many changes were heard of, and the chats of the last ones.
    heard: u64,
    changes: VecDeque<String>,
    files: VecDeque<KeptFile>,
}

/// When something was asked for: whether what came of it may be kept.
#[derive(Debug, Clone, Copy)]
struct Mark {
    epoch: u64,
    heard: u64,
}

impl Cache {
    /// Everything kept goes, and what is on its way is not kept: a session, an account or an access
    /// ended.
    pub(super) fn clear(&self) {
        let mut pages = lock(&self.0);
        pages.epoch += 1;
        pages.kept.clear();
        pages.files.clear();
    }

    /// What was kept too long goes.
    fn purge(&self) {
        let now = Instant::now();
        let mut pages = lock(&self.0);
        pages.kept.retain(|k| now.duration_since(k.at) < KEPT_FOR);
        pages.files.retain(|k| now.duration_since(k.at) < FILE_KEPT_FOR);
    }

    /// Something in `chat` (by Telemost's ID) is new, edited or gone: what was read of it goes.
    pub(super) fn changed(&self, chat: &str) {
        let mut pages = lock(&self.0);
        pages.kept.retain(|k| !k.asked.chats().contains(&chat));
        pages.files.retain(|k| k.chat != chat);
        pages.heard += 1;
        pages.changes.push_back(chat.to_owned());
        if pages.changes.len() > CHANGES {
            pages.changes.pop_front();
        }
    }

    fn mark(&self) -> Mark {
        let pages = lock(&self.0);
        Mark {
            epoch: pages.epoch,
            heard: pages.heard,
        }
    }

    fn get(&self, plugin: &str, install: u64, generation: u64, me: &str, asked: &Asked) -> Option<Arc<Got>> {
        let mut pages = lock(&self.0);
        let now = Instant::now();
        pages
            .kept
            .retain(|k| k.generation == generation && now.duration_since(k.at) < KEPT_FOR);
        let of = |k: &&Kept| k.plugin == plugin && k.install == install && k.me == me && &k.asked == asked;
        pages.kept.iter().find(of).map(|k| k.got.clone())
    }

    /// The text of file `file_id` of `chat` read for `plugin` a short while ago.
    fn file(&self, of: &FileOf, chat: &str, file_id: &str) -> Option<Arc<FileText>> {
        let mut pages = lock(&self.0);
        let now = Instant::now();
        pages
            .files
            .retain(|k| k.generation == of.generation && now.duration_since(k.at) < FILE_KEPT_FOR);
        let found = |k: &&KeptFile| {
            k.plugin == of.plugin && k.install == of.install && k.me == of.me && k.chat == chat && k.file_id == file_id
        };
        pages.files.iter().find(found).map(|k| k.text.clone())
    }

    /// Keeps the text of file `file_id` of `chat` read for a plugin since `mark`, unless the chat changed
    /// meanwhile. The plugin with the most gives way, by bytes and by count.
    fn put_file(&self, mark: Mark, of: &FileOf, chat: &str, file_id: &str, text: Arc<FileText>) -> bool {
        let mut pages = lock(&self.0);
        let since = usize::try_from(pages.heard - mark.heard).unwrap_or(usize::MAX);
        if pages.epoch != mark.epoch
            || since > pages.changes.len()
            || pages.changes.iter().rev().take(since).any(|c| c == chat)
        {
            return false;
        }
        let files = &mut pages.files;
        files.retain(|k| k.plugin != of.plugin || k.chat != chat || k.file_id != file_id);
        files.push_back(KeptFile {
            at: Instant::now(),
            plugin: of.plugin.to_owned(),
            install: of.install,
            generation: of.generation,
            me: of.me.to_owned(),
            chat: chat.to_owned(),
            file_id: file_id.to_owned(),
            text,
        });
        let bytes = |files: &VecDeque<KeptFile>| files.iter().map(|k| k.text.text.len()).sum::<usize>();
        while files.len() > FILES_KEPT || bytes(files) > FILE_KEPT_BYTES {
            let over = files.len() > FILES_KEPT;
            let mut held: BTreeMap<&str, usize> = BTreeMap::new();
            for k in files.iter() {
                *held.entry(&k.plugin).or_default() += if over { 1 } else { k.text.text.len() };
            }
            let most = held.iter().max_by_key(|(_, n)| **n).map(|(p, _)| (*p).to_owned());
            let Some(at) = files.iter().position(|k| Some(&k.plugin) == most.as_ref()) else {
                break;
            };
            files.remove(at);
        }
        true
    }

    /// Keeps what was asked for at `mark`; whether it did. Not when it changed on the way.
    #[allow(clippy::too_many_arguments)]
    fn put(
        &self,
        mark: Mark,
        plugin: &str,
        install: u64,
        generation: u64,
        me: &str,
        asked: Asked,
        got: Arc<Got>,
    ) -> bool {
        let mut pages = lock(&self.0);
        let since = usize::try_from(pages.heard - mark.heard).unwrap_or(usize::MAX);
        let changed = |c: &String| asked.chats().contains(&c.as_str());
        if pages.epoch != mark.epoch
            || since > pages.changes.len()
            || pages.changes.iter().rev().take(since).any(changed)
        {
            return false;
        }
        let kept = &mut pages.kept;
        kept.retain(|k| k.plugin != plugin || k.asked != asked);
        kept.push_back(Kept {
            at: Instant::now(),
            plugin: plugin.to_owned(),
            install,
            generation,
            me: me.to_owned(),
            asked,
            got,
        });
        // The plugin with the most gives way, not one that read little.
        while kept.len() > KEPT_PAGES || kept.iter().map(|k| k.got.bytes()).sum::<usize>() > KEPT_BYTES {
            let mut of: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
            for k in kept.iter() {
                let (bytes, pages) = of.entry(&k.plugin).or_default();
                (*bytes, *pages) = (*bytes + k.got.bytes(), *pages + 1);
            }
            let over = kept.len() > KEPT_PAGES;
            let most = of
                .iter()
                .max_by_key(|(_, (bytes, pages))| if over { *pages } else { *bytes });
            let most = most.map(|(plugin, _)| (*plugin).to_owned());
            let Some(at) = kept.iter().position(|k| Some(&k.plugin) == most.as_ref()) else {
                break;
            };
            kept.remove(at);
        }
        true
    }
}

/// What a search found (newest first), the chats it was not made in, and whether there may be more
/// than it gave.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub(super) messages: Vec<Read>,
    pub(super) failed: Vec<String>,
    pub(super) partial: bool,
    /// The group chats searched, by their organization: where Mostik may look itself, for the user alone
    /// (see [`super::hints`]).
    pub(super) orgs: BTreeMap<u64, BTreeSet<String>>,
}

/// How a read is made: in which session, how long it may wait, and how many requests are left to
/// it; each made is taken off.
#[derive(Clone)]
pub(super) struct Budget {
    /// The plugin it is for, and its installation.
    pub(super) id: String,
    pub(super) install: u64,
    pub(super) generation: u64,
    pub(super) until: Instant,
    pub(super) requests: u32,
    /// Whether what it is for goes on, and may read the chat (by Telemost's ID) when one is given.
    /// Asked before each request, also after a wait for the gate.
    pub(super) goes_on: GoesOn,
}

pub(super) type GoesOn = Arc<dyn Fn(Option<&str>) -> bool + Send + Sync>;

impl Budget {
    fn left(&self) -> Duration {
        self.until.saturating_duration_since(Instant::now())
    }

    /// Why no request may be made any more, when none may.
    pub(super) fn spent(&self) -> Option<&'static str> {
        if !(self.goes_on)(None) {
            return Some("the call was cancelled, or its read access ended");
        }
        if self.requests == 0 {
            return Some("too many reads in one run");
        }
        (self.left() < LEAST_LEFT).then_some("out of time for reading")
    }
}

/// A page of `chat`, at most `limit` messages, newest first, and the time to read on from when there
/// may be more. Asked once: a plugin's read is not repeated, nor a closed connection waited for, as
/// the app's own pages are: it holds a thread.
pub(super) async fn page(
    app: &AppHandle,
    budget: &mut Budget,
    chat: &str,
    page: Page,
    limit: u16,
) -> Result<(Vec<Read>, Option<u64>), String> {
    let mark = app.state::<AppState>().plugins.kept.mark();
    let live = live(&app.state::<AppState>()).await?;
    own_chat(&live, chat)?;
    if let Page::Thread { parent, .. } = page
        && convert::thread_chat_id(chat, parent).is_none()
    {
        return Err("the chat has no threads".into());
    }
    let asked = Asked::Page {
        chat: chat.to_owned(),
        page,
        limit,
    };
    let got = ask(app, &live, mark, budget, asked).await?;
    Ok((got.messages.clone(), got.more))
}

/// Searches `chats` for `query`, each by itself: an answer of more of them together would have matches of
/// others among them, and what a plugin gets and spends would tell it whether chats not given match. A chat
/// there is no request left for is not searched, and said to be so.
pub(super) async fn search(
    app: &AppHandle,
    budget: &mut Budget,
    chats: &[String],
    query: &str,
) -> Result<Found, String> {
    let live = live(&app.state::<AppState>()).await?;
    for chat in chats {
        own_chat(&live, chat)?;
    }
    let orgs = {
        let sh = live.shared.lock().map_err(|e| e.to_string())?;
        by_organization(chats, &sh.orgs, &sh.chat_orgs)
    };
    let mut found = Found {
        orgs,
        ..Found::default()
    };
    let mut refused = None;
    for chat in chats {
        let asked = Asked::InChat {
            chat: chat.clone(),
            query: query.to_owned(),
        };
        match ask(app, &live, app.state::<AppState>().plugins.kept.mark(), budget, asked).await {
            Ok(got) => {
                found.partial |= got.more.is_some();
                found.messages.extend(got.messages.iter().cloned());
            }
            Err(e) => {
                found.failed.push(chat.clone());
                refused = Some(e);
            }
        }
    }
    // Nothing was searched at all: why, not an empty answer.
    if found.failed.len() == chats.len()
        && let Some(e) = refused
    {
        return Err(e);
    }
    let mut seen = BTreeSet::new();
    found
        .messages
        .retain(|m| seen.insert((m.view.chat.clone(), m.view.thread, m.view.ts)));
    found.messages.sort_by_key(|m| std::cmp::Reverse(m.view.ts));
    Ok(found)
}

/// How many matches of `query` the search of organization `org` gives in chats other than `chats`.
pub(super) async fn elsewhere(
    app: &AppHandle,
    budget: &mut Budget,
    org: u64,
    chats: BTreeSet<String>,
    query: &str,
) -> Result<BTreeMap<String, u32>, String> {
    let live = live(&app.state::<AppState>()).await?;
    // Not through what is kept: by what it would push out of the plugin's own, an organization's answer, for the
    // user's hints alone, would tell of chats not granted.
    let of: Vec<&str> = chats.iter().map(String::as_str).collect();
    let wanted = |c: &str| chats.contains(c);
    let search = || found(&live, query, ("organization_id", json!(org)), ORG_FOUND, wanted);
    Ok(with_token(app, &live, budget, &of, search).await?.elsewhere)
}

/// The group chats of `chats`, by the organization of the user's they are of.
fn by_organization(
    chats: &[String],
    mine: &[u64],
    orgs: &BTreeMap<String, Vec<u64>>,
) -> BTreeMap<u64, BTreeSet<String>> {
    let mut by: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    for chat in chats {
        let org = orgs.get(chat).into_iter().flatten().find(|o| mine.contains(o));
        if let Some(org) = org.filter(|_| !mostik_core::ChatId(chat.clone()).is_personal()) {
            by.entry(*org).or_default().insert(chat.clone());
        }
    }
    by
}

/// Only a chat that is still the user's (not one left since the grant), and never the service one.
pub(super) fn own_chat(live: &Live, chat: &str) -> Result<(), String> {
    let sh = live.shared.lock().map_err(|e| e.to_string())?;
    if !sh.titles.contains_key(chat) || sh.service.contains(chat) {
        return Err("not a chat of yours".into());
    }
    Ok(())
}

/// What `asked` brings: kept, or asked of Telemost through the gate, each request by itself.
async fn ask(
    app: &AppHandle,
    live: &Arc<Live>,
    mark: Mark,
    budget: &mut Budget,
    asked: Asked,
) -> Result<Arc<Got>, String> {
    let state = app.state::<AppState>();
    let generation = budget.generation;
    if let Some(kept) = state
        .plugins
        .kept
        .get(&budget.id, budget.install, generation, &live.me.0, &asked)
    {
        return Ok(kept);
    }
    let chats = asked.chats();
    let got = match &asked {
        Asked::Page { .. } => through(app, budget, &chats, request(live, &asked)).await?,
        Asked::InChat { .. } => with_token(app, live, budget, &chats, || request(live, &asked)).await?,
    };
    let got = Arc::new(got);
    // Kept for this session and account only: ones that ended meanwhile keep nothing for the next.
    let kept = &state.plugins.kept;
    if state.session.is_current(generation)
        && kept.put(
            mark,
            &budget.id,
            budget.install,
            generation,
            &live.me.0,
            asked,
            got.clone(),
        )
    {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(KEPT_FOR + Duration::from_secs(1)).await;
            app.state::<AppState>().plugins.kept.purge();
        });
    }
    Ok(got)
}

/// A request of Telemost's web API about `chats` through the gate (see [`through`]), with a token: one is
/// fetched first when there is none, and once more when Telemost did not take it.
async fn with_token<T, F>(
    app: &AppHandle,
    live: &Live,
    budget: &mut Budget,
    chats: &[&str],
    request: impl Fn() -> F,
) -> Result<T, String>
where
    F: Future<Output = (Ended, Result<T, String>)>,
{
    let token = move || async move {
        match live.web.fetch_token().await {
            Ok(()) => (Ended::Answered, Ok(())),
            Err(e) => failure(e),
        }
    };
    if !live.web.has_token() {
        through(app, budget, chats, token()).await?;
    }
    let got = through(app, budget, chats, request()).await;
    if !matches!(&got, Err(e) if e == STALE) || budget.requests <= 1 {
        return got;
    }
    through(app, budget, chats, token()).await?;
    let again = async {
        match request().await {
            // Not the token then: Telemost does not take the request.
            (_, Err(e)) if e == STALE => (Ended::TooMany(None), Err("Telemost refuses the request".to_owned())),
            answer => answer,
        }
    };
    through(app, budget, chats, again).await
}

/// One request about `chats` (by Telemost's IDs) through the gate, off the budget.
async fn through<T>(
    app: &AppHandle,
    budget: &mut Budget,
    chats: &[&str],
    request: impl Future<Output = (Ended, Result<T, String>)>,
) -> Result<T, String> {
    if let Some(why) = budget.spent() {
        return Err(why.into());
    }
    let until = budget.until;
    let request = async {
        // What is left after the turn was waited for, if that is less than a request may take.
        let left = until.saturating_duration_since(Instant::now());
        match tokio::time::timeout(READ_TIMEOUT.min(left), request).await {
            Ok(answer) => answer,
            Err(_) if left < READ_TIMEOUT => (Ended::CutShort, Err("out of time for reading".to_owned())),
            Err(_) => (Ended::Failed, Err("Telemost did not answer in time".to_owned())),
        }
    };
    let dir = dir(app)?;
    let state = app.state::<AppState>();
    let gate = &state.plugins.gate;
    let wait = budget.left().saturating_sub(LEAST_LEFT);
    // For one of its chats at least: what comes of the others goes nowhere.
    let goes_on = || chats.iter().any(|c| (budget.goes_on)(Some(c)));
    let answer = gate
        .pass(
            &dir,
            state.plugins.asker(&budget.id),
            wait,
            WebClient::throttled,
            goes_on,
            request,
        )
        .await
        .map_err(|refused| refused.to_string())?;
    budget.requests -= 1;
    answer
}

/// The people in group `chat`: one request (and a token's, when it needs one), whatever it brings.
pub(super) async fn members(
    app: &AppHandle,
    budget: &mut Budget,
    chat: &str,
) -> Result<(Vec<MemberView>, bool), String> {
    let live = live(&app.state::<AppState>()).await?;
    own_chat(&live, chat)?;
    let web = &live.web;
    let request = move || async move {
        let params = json!({ "chat_id": chat, "limit": limits::MAX_MEMBERS + 1 });
        let v = match web.clone_light().rpc_unrepeated("get_chat_members", params).await {
            Ok(v) => v,
            Err(e) => return failure(e),
        };
        if rpc_ok(&v).is_err() {
            let code = v.pointer("/data/code").and_then(Value::as_str).unwrap_or_default();
            let how = search_error(code);
            return (how, Err(said(how)));
        }
        (Ended::Answered, Ok(convert::members(&v)))
    };
    let found = with_token(app, &live, budget, &[chat], request).await?;
    let more = found.len() > limits::MAX_MEMBERS;
    let names = live.shared.lock().map(|sh| sh.names.clone()).unwrap_or_default();
    let members = found
        .into_iter()
        .take(limits::MAX_MEMBERS)
        .map(|m| {
            let name = match m.profile.display_name.trim() {
                "" => names.get(&m.profile.id.0).map_or("", String::as_str),
                name => name,
            };
            MemberView {
                name: one_line(name, 128),
                admin: matches!(m.role.as_str(), "admin" | "owner"),
                me: m.profile.id == live.me,
            }
        })
        .collect();
    Ok((members, more))
}

/// A file of a message as a plugin reads it: its name and size, and its text.
pub(super) struct FileRead {
    pub(super) name: String,
    pub(super) size: u64,
    pub(super) text: Arc<FileText>,
}

/// Which file is read: file `index` of message `ts` of `chat` (by Telemost's ID), of the thread under
/// message `thread` when given.
pub(super) struct FileAt<'a> {
    pub(super) chat: &'a str,
    pub(super) thread: Option<u64>,
    pub(super) ts: u64,
    pub(super) index: usize,
}

/// Why a file was not read, and whether its message was: what the plugin then learnt of it is a read of
/// that message.
#[derive(Debug)]
pub(super) struct FileError {
    pub(super) looked: bool,
    pub(super) reason: String,
}

/// What a file that is not read is, in Mostik's words.
pub(super) const NOT_TEXT: &str =
    "not a text file (only UTF-8 or UTF-16 text is read: no pictures, PDF, office documents or archives)";
/// What Telemost's refusal of a file (it is gone, or not for this account) is, in Mostik's words.
const FILE_REFUSED: &str = "Telemost did not give the file";

/// The text of the file `at` for the plugin of `budget` installed as `install`: the message is read again
/// (it is still there, and its file is that one), then the file, through the gate as any request, unless
/// it was a short while ago. A picture, a file whose name says it is no text, and one larger than
/// [`limits::MAX_FILE_BYTES`] are refused before any of it is fetched.
pub(super) async fn file(
    app: &AppHandle,
    budget: &mut Budget,
    install: u64,
    at: FileAt<'_>,
) -> Result<FileRead, FileError> {
    let unread = |reason: String| FileError { looked: false, reason };
    let looked = |reason: String| FileError { looked: true, reason };
    let FileAt {
        chat,
        thread,
        ts,
        index,
    } = at;
    let state = app.state::<AppState>();
    let mark = state.plugins.kept.mark();
    let live = live(&state).await.map_err(unread)?;
    own_chat(&live, chat).map_err(unread)?;
    let before = Some(ts.saturating_add(1));
    let page = match thread {
        Some(parent) if convert::thread_chat_id(chat, parent).is_none() => {
            return Err(unread("the chat has no threads".into()));
        }
        Some(parent) => Page::Thread { parent, before },
        None => Page::Before(before),
    };
    let asked = Asked::Page {
        chat: chat.to_owned(),
        page,
        limit: 1,
    };
    let got = ask(app, &live, mark, budget, asked).await.map_err(unread)?;
    let message = got
        .messages
        .iter()
        .find(|m| m.view.ts == ts && m.view.thread == thread)
        .ok_or_else(|| {
            unread("no such message: it was deleted, or it is a reply of a thread (give the thread)".into())
        })?;
    let a = message
        .files
        .get(index)
        .ok_or_else(|| looked("the message has no such file".into()))?;
    let name = one_line(&mostik_core::plain_file_name(&a.name), 128);
    if a.kind == AttachmentKind::Image || !named_as_text(&a.name) {
        return Err(looked(NOT_TEXT.into()));
    }
    if a.size > limits::MAX_FILE_BYTES {
        return Err(looked(over()));
    }
    // An ID no address may be made of is not asked for: it would only count as a failure.
    if !mostik_yandex::web::valid_file_id(&a.file_id) {
        return Err(looked(FILE_REFUSED.into()));
    }
    let plugin = budget.id.clone();
    let of = FileOf {
        plugin: &plugin,
        install,
        generation: budget.generation,
        me: &live.me.0,
    };
    let kept = &state.plugins.kept;
    let text = match kept.file(&of, chat, &a.file_id) {
        Some(text) => text,
        None => {
            let fetched = async {
                match live.web.fetch_file(&a.file_id, None, limits::MAX_FILE_BYTES).await {
                    Ok((bytes, _)) => (Ended::Answered, Ok(bytes)),
                    Err(e) => file_failure(e),
                }
            };
            let bytes = through(app, budget, &[chat], fetched).await.map_err(looked)?;
            let text = text_of(&bytes).ok_or_else(|| looked(NOT_TEXT.into()))?;
            let length = text.chars().count();
            let text = Arc::new(FileText { text, length });
            if state.session.is_current(of.generation) && kept.put_file(mark, &of, chat, &a.file_id, text.clone()) {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(FILE_KEPT_FOR + Duration::from_secs(1)).await;
                    app.state::<AppState>().plugins.kept.purge();
                });
            }
            text
        }
    };
    Ok(FileRead {
        name,
        size: a.size,
        text,
    })
}

/// Why a file too large is not read.
fn over() -> String {
    format!("the file is over {} KB", limits::MAX_FILE_BYTES / 1024)
}

/// How a download of a file ended. A file Telemost answered it does not give (gone, not this account's)
/// says nothing of Telemost, so it is no failure of the gate; nor is a file larger than its size said.
fn file_failure<T>(e: WebError) -> (Ended, Result<T, String>) {
    let http = |e: &WebError| match e {
        WebError::BadResponse(said) => said
            .strip_prefix("file: HTTP ")
            .and_then(|s| s.get(..3)?.parse::<u16>().ok()),
        _ => None,
    };
    match (http(&e), e) {
        (_, WebError::TooLarge(_)) => (Ended::Answered, Err(over())),
        (_, WebError::TooMany { wait, .. }) => (Ended::TooMany(wait), Err(TOO_MANY.into())),
        (Some(429), _) => (Ended::TooMany(None), Err(TOO_MANY.into())),
        (Some(400..500), _) | (_, WebError::Unauthorized | WebError::BadFileId) => {
            (Ended::Answered, Err(FILE_REFUSED.into()))
        }
        _ => (Ended::Failed, Err(NO_ANSWER.into())),
    }
}

/// Whether a file named `name` may be a text: not one whose extension is of a picture, a sound, a video, a
/// font, a PDF, a document of an office program, an archive or a program. A name that tells nothing may be.
fn named_as_text(name: &str) -> bool {
    const NOT_TEXT: [&str; 63] = [
        "png", "jpg", "jpeg", "gif", "webp", "bmp", "heic", "heif", "avif", "tif", "tiff", "ico", "psd", "mp3", "m4a",
        "ogg", "oga", "opus", "wav", "flac", "aac", "wma", "mp4", "m4v", "mov", "avi", "mkv", "webm", "wmv", "3gp",
        "ttf", "otf", "woff", "woff2", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp",
        "pages", "numbers", "zip", "rar", "7z", "gz", "tgz", "bz2", "xz", "zst", "tar", "jar", "apk", "exe", "dll",
        "so", "dmg", "iso", "wasm",
    ];
    let extension = name.rsplit_once('.').map(|(_, e)| e.trim().to_lowercase());
    !extension.is_some_and(|e| NOT_TEXT.contains(&e.as_str()))
}

/// The text of a file of `bytes`, when it is one: UTF-8, with or without its mark, or UTF-16 that begins
/// with its mark; without NUL and with few other control characters, cleaned of hidden characters as
/// messages are, with the line ends of any system as `\n` and without what a terminal takes for colours or
/// a title. `None` for anything else.
fn text_of(bytes: &[u8]) -> Option<String> {
    let text = match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8(rest.to_vec()).ok()?,
        [0xFF, 0xFE, rest @ ..] | [0xFE, 0xFF, rest @ ..] if rest.len() % 2 == 0 => {
            let little = bytes[0] == 0xFF;
            let units = rest.as_chunks::<2>().0.iter().map(|p| match little {
                true => u16::from_le_bytes(*p),
                false => u16::from_be_bytes(*p),
            });
            char::decode_utf16(units).collect::<Result<String, _>>().ok()?
        }
        _ => String::from_utf8(bytes.to_vec()).ok()?,
    };
    let text = without_terminal(&text).replace("\r\n", "\n").replace('\r', "\n");
    let control = |c: &char| c.is_control() && !matches!(c, '\n' | '\t' | '\u{0C}');
    if text.contains('\0') || text.chars().filter(control).count() * 100 > text.chars().count().max(1) {
        return None;
    }
    Some(clean(&text, usize::MAX))
}

/// `text` without the sequences a terminal takes for colours, moves and a window's title (CSI, `ESC [`
/// up to its final character, and OSC, `ESC ]` up to BEL or `ESC \`): a log written with them reads as it
/// was shown. One broken off at a line's end ends there.
fn without_terminal(text: &str) -> String {
    const ESC: char = '\u{1B}';
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            (ESC, Some('[')) => {
                chars.next();
                while let Some(&c) = chars.peek() {
                    if !('\u{20}'..='\u{7E}').contains(&c) {
                        break;
                    }
                    chars.next();
                    if c >= '\u{40}' {
                        break;
                    }
                }
            }
            (ESC, Some(']')) => {
                chars.next();
                while let Some(&c) = chars.peek() {
                    if c == '\n' {
                        break;
                    }
                    chars.next();
                    if c == '\u{07}' || (c == ESC && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// How a request whose token Telemost did not take ended.
const STALE: &str = "Telemost did not take the request's token: try again";
/// How others did, in Mostik's words: what the server says may name what the plugin is not to know.
const NO_ANSWER: &str = "Telemost did not answer: try again later";
const REFUSED: &str = "Telemost refused the request";
const TOO_MANY: &str = "Telemost says there are too many requests";

/// The words for an error the server answered with.
fn said(how: Ended) -> String {
    let words = match how {
        Ended::TooMany(_) => TOO_MANY,
        Ended::Answered => REFUSED,
        Ended::Failed | Ended::CutShort => NO_ANSWER,
    };
    words.to_owned()
}

fn failure<T>(e: WebError) -> (Ended, Result<T, String>) {
    match e {
        WebError::TooMany { wait, .. } => (Ended::TooMany(wait), Err(TOO_MANY.into())),
        WebError::StaleToken { .. } => (Ended::Answered, Err(STALE.into())),
        _ => (Ended::Failed, Err(NO_ANSWER.into())),
    }
}

type Answer = (Ended, Result<Got, String>);

async fn request(live: &Live, asked: &Asked) -> Answer {
    match asked {
        Asked::Page { chat, page, limit } => history(live, chat, *page, *limit).await,
        Asked::InChat { chat, query } => found(live, query, ("chat_id", json!(chat)), CHAT_FOUND, |c| c == chat).await,
    }
}

/// What an error answer of `history` says of Telemost. Its status is as gRPC's: 8 is "too much asked", 3, 5 and 7 that
/// there is no such chat or thread for the user, which says nothing of Telemost, as `ErrorInfos` of a chat do not, nor
/// that the user is not in it, whatever its status.
fn failure_of(body: &Value) -> Ended {
    if crate::backend::service::not_member(body) {
        return Ended::Answered;
    }
    match body.get("Status").and_then(Value::as_u64) {
        Some(8 | 429) => Ended::TooMany(None),
        Some(3 | 5 | 7) => Ended::Answered,
        None if convert::reports_error(body) => Ended::Answered,
        _ => Ended::Failed,
    }
}

async fn history(live: &Live, chat: &str, page: Page, limit: u16) -> Answer {
    let failed = |e: &str| (Ended::Failed, Err(e.to_owned()));
    let count = u32::from(limit);
    let request = match page {
        Page::Before(before) => HistoryRequest::page(chat, count, before),
        Page::After(after) => HistoryRequest::page_after(chat, count, after),
        Page::Thread { parent, before } => match convert::thread_chat_id(chat, parent) {
            Some(thread) => HistoryRequest::page(&thread, count, before),
            None => return failed("the chat has no threads"),
        },
    };
    // Telemost gets the app's own time to answer; the plugin stops waiting sooner (see
    // `READ_TIMEOUT`), and a call it gave up on is dropped before it could count as unanswered.
    let body = match live
        .xiva
        .call("history", &request, crate::backend::messages::HISTORY_TIMEOUT_S)
        .await
    {
        Ok(body) => body,
        Err(_) => return failed(NO_ANSWER),
    };
    if body.get("Chats").is_none() || crate::backend::messages::check_chat_page(&body).is_err() {
        return (failure_of(&body), Err("Telemost did not return the history".into()));
    }
    let more = read_on(&convert::record_times(&body), page, count);
    let data = convert::from_history(&body, Some(&live.me));
    let mut messages: Vec<Message> = data
        .messages
        .into_iter()
        .filter(|m| m.chat_id.0 == chat)
        .filter(|m| match page {
            Page::Thread { parent, .. } => m.thread_parent == Some(parent),
            Page::Before(_) => m.thread_parent.is_none(),
            Page::After(after) => m.thread_parent.is_none() && m.ts > after,
        })
        .collect();
    messages.sort_by_key(|m| std::cmp::Reverse(m.ts));
    // No more than asked for, whatever the server sent: the grant's budget counts these. After a
    // time, the first ones.
    if matches!(page, Page::After(_)) {
        let extra = messages.len().saturating_sub(usize::from(limit));
        messages.drain(..extra);
    }
    messages.truncate(usize::from(limit));
    let messages = read(live, &messages, &data.users);
    let got = Got {
        messages,
        more,
        ..Got::default()
    };
    (Ended::Answered, Ok(got))
}

/// The time to read on from after a page of records at `times` (deleted ones and notes are among
/// them, and may be all there is), when it was a full one of `limit`.
fn read_on(times: &[u64], page: Page, limit: u32) -> Option<u64> {
    let limit = limit as usize;
    match page {
        Page::After(after) => {
            let later = times.iter().filter(|&&t| t > after);
            (later.clone().count() >= limit).then(|| later.max().copied()).flatten()
        }
        Page::Before(_) | Page::Thread { .. } => (times.len() >= limit).then(|| times.iter().min().copied()).flatten(),
    }
}

/// The newest matches of `query`, at most `limit`, in the chat or the organization `scope` names; those of
/// chats not `wanted` are only counted. `more` when there are more matches than it gave.
async fn found(live: &Live, query: &str, scope: (&str, Value), limit: u32, wanted: impl Fn(&str) -> bool) -> Answer {
    let mut params = json!({ "query": query, "entities": ["messages"], "limit": limit });
    params[scope.0] = scope.1;
    let mut web = live.web.clone_light();
    // Not repeated when it fails, as the app's own searches are: each request counts.
    let v = match web.rpc_unrepeated("search", params).await {
        Ok(v) => v,
        Err(e) => return failure(e),
    };
    if rpc_ok(&v).is_err() {
        let code = v.pointer("/data/code").and_then(Value::as_str).unwrap_or_default();
        let how = search_error(code);
        return (how, Err(said(how)));
    }
    let (mut messages, users) = convert::search_messages(&v, Some(&live.me));
    let total = v.pointer("/data/messages/total").and_then(Value::as_u64);
    let given = v
        .pointer("/data/messages/items")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let more = total.map_or(given >= limit as usize, |t| t > given as u64).then_some(0);
    let mut elsewhere: BTreeMap<String, u32> = BTreeMap::new();
    for m in messages.iter().filter(|m| !wanted(&m.chat_id.0)) {
        *elsewhere.entry(m.chat_id.0.clone()).or_default() += 1;
    }
    messages.retain(|m| wanted(&m.chat_id.0));
    let messages = read(live, &messages, &users);
    (
        Ended::Answered,
        Ok(Got {
            messages,
            more,
            elsewhere,
        }),
    )
}

/// What an error `code` of a search says of Telemost. Only one that can be of this search alone (its
/// words, a chat the user cannot read) is an answer; any other may be a server in trouble.
fn search_error(code: &str) -> Ended {
    let code = code.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| code.contains(w));
    if has(&["limit", "many", "throttl", "flood", "captcha", "quota", "429"]) {
        Ended::TooMany(None)
    } else if has(&[
        "param",
        "argument",
        "valid",
        "bad_request",
        "forbidden",
        "access",
        "permission",
        "found",
    ]) {
        Ended::Answered
    } else {
        Ended::Failed
    }
}

/// The messages as plugins see them. Only real names: a user without one has their Telemost ID in
/// its place.
pub(super) fn read(live: &Live, messages: &[Message], users: &[User]) -> Vec<Read> {
    let names: BTreeMap<&str, &str> = users
        .iter()
        .filter(|u| u.has_name())
        .map(|u| (u.id.0.as_str(), u.display_name.as_str()))
        .collect();
    messages
        .iter()
        .map(|m| {
            let mut view = message_view(live, m);
            if view.author.is_empty() {
                view.author = one_line(names.get(m.author.0.as_str()).copied().unwrap_or_default(), 128);
            }
            view.thread = m.thread_parent;
            view.replies = m.thread.as_ref().map_or(0, |t| t.reply_count);
            view.reactions = m
                .reactions
                .iter()
                .map(|r| ReactionView {
                    emoji: one_line(&r.emoji, 32),
                    count: r.count,
                })
                .collect();
            view.edited = m.edited;
            view.mine = m.author == live.me;
            view.mentions_me = live
                .shared
                .lock()
                .is_ok_and(|sh| crate::backend::notify::mentions_me(&sh, m));
            view.important = m.important;
            view.kind = kind(m).map(str::to_owned);
            let inside = |f: &mostik_core::Forwarded| {
                let text = quoted(f);
                let text = live.shared.lock().ok().map_or_else(String::new, |sh| {
                    crate::backend::notify::with_names(&sh, |who| mostik_core::markup::plain(&text, who))
                });
                let origin = f.chat_id.as_ref().map(|c| c.0.clone());
                let author = one_line(&f.author_name, 128);
                let (text, cut) = clean_cut(&text, MAX_INSIDE);
                (origin, QuoteView { author, text }, cut)
            };
            // More forwarded than it gets: how many it gets says as much already.
            view.cut |= m.forwarded.iter().filter(|f| !f.reply).count() > MAX_FORWARDED;
            Read {
                quote: m.forwarded.iter().find(|f| f.reply).map(inside),
                forwarded: m
                    .forwarded
                    .iter()
                    .filter(|f| !f.reply)
                    .take(MAX_FORWARDED)
                    .map(inside)
                    .collect(),
                files: m.attachments.iter().take(MAX_FILES).cloned().collect(),
                view,
            }
        })
        .collect()
}

/// What is quoted of `f`, in the words and signs of the original. The fragment is a field of the
/// message that quotes, so whoever wrote that one wrote it: it only tells which part of the original
/// is quoted, word for word, else all of it is. A part has … where it is cut. A quote whose original
/// is gone says nothing.
fn quoted(f: &mostik_core::Forwarded) -> std::borrow::Cow<'_, str> {
    let text = f.text.as_str();
    let Some(part) = f.quote.as_deref().and_then(|q| part(text, q)) else {
        return text.into();
    };
    let (before, after) = (&text[..part.start], &text[part.end..]);
    let cut = |s: &str| if words(s).is_empty() { "" } else { "…" };
    format!("{}{}{}", cut(before), &text[part], cut(after)).into()
}

/// The words of `s` and where they are.
fn words(s: &str) -> Vec<(std::ops::Range<usize>, String)> {
    let mut out: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for (at, c) in s.char_indices().filter(|(_, c)| c.is_alphanumeric()) {
        let end = at + c.len_utf8();
        match out.last_mut() {
            Some((range, word)) if range.end == at => {
                range.end = end;
                word.extend(c.to_lowercase());
            }
            _ => out.push((at..end, c.to_lowercase().collect())),
        }
    }
    out
}

/// The longest text a quote is looked for in, and quote, in bytes: many times what a message may have.
const MAX_QUOTED: usize = 256 * 1024;

/// Where `text` has the words of `fragment`, with the signs at them; not looked for in what is longer than a
/// message may be.
fn part(text: &str, fragment: &str) -> Option<std::ops::Range<usize>> {
    if text.len().max(fragment.len()) > MAX_QUOTED {
        return None;
    }
    let (have, want) = (words(text), words(fragment));
    if want.is_empty() {
        return None;
    }
    let found = &have[found_at(&have, &want)?..][..want.len()];
    let sign = |c: &char| !c.is_alphanumeric() && !c.is_whitespace();
    let (first, last) = (found.first()?.0.start, found.last()?.0.end);
    let before: usize = text[..first].chars().rev().take_while(sign).map(char::len_utf8).sum();
    let after: usize = text[last..].chars().take_while(sign).map(char::len_utf8).sum();
    Some(first - before..last + after)
}

/// Where `want` (not empty) first is in `have`, by the words: Knuth-Morris-Pratt, linear in both. They are of
/// the server's, and words that repeat would cost an ordinary search the product of the two lengths.
fn found_at<T>(have: &[(T, String)], want: &[(T, String)]) -> Option<usize> {
    // Of each start of `want`, how many of its words are its end too.
    let mut back = vec![0; want.len()];
    let mut n = 0;
    for i in 1..want.len() {
        while n > 0 && want[i].1 != want[n].1 {
            n = back[n - 1];
        }
        n += usize::from(want[i].1 == want[n].1);
        back[i] = n;
    }
    n = 0;
    for (i, (_, word)) in have.iter().enumerate() {
        while n > 0 && *word != want[n].1 {
            n = back[n - 1];
        }
        n += usize::from(*word == want[n].1);
        if n == want.len() {
            return Some(i + 1 - n);
        }
    }
    None
}

/// What a message is when not a text.
fn kind(m: &Message) -> Option<&'static str> {
    if m.call.is_some() {
        return Some("call");
    }
    if m.system.is_some() {
        return Some("system");
    }
    m.media.as_ref().map(|media| match media {
        Media::Voice(_) => "voice",
        Media::Sticker(_) => "sticker",
        Media::Unsupported => "other",
    })
}

/// Takes messages off the end until they fit into one reply to a plugin. One message always does:
/// the texts in it are bounded, and one that is still too long is cut, so no message makes a page
/// read as the end of the chat.
pub(super) fn fit(messages: &mut Vec<MessageView>) {
    let most = limits::MAX_MESSAGE_BYTES - 4096;
    // Each is measured once: with the brackets of the list and a comma after each before it.
    let mut all = 2;
    let fits = messages.iter().take_while(|m| {
        all += serde_json::to_vec(m).map_or(usize::MAX / 2, |v| v.len()) + usize::from(all > 2);
        all <= most
    });
    let fits = fits.count();
    messages.truncate(fits.max(1));
    if fits == 0
        && let Some(m) = messages.first_mut()
    {
        m.forwarded.clear();
        m.quote = None;
        m.files.clear();
        m.reactions.clear();
        m.text = clean(&m.text, 20_000);
        m.cut = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_of_the_history_tells_of_telemost_or_of_the_chat() {
        let of = |v: Value| failure_of(&v);
        assert!(matches!(of(json!({"Status": 8, "Chats": []})), Ended::TooMany(None)));
        assert!(matches!(of(json!({"Status": 7})), Ended::Answered));
        let left = json!({"Chats": [], "ErrorInfos": [{"Message": "the user is not in chat members"}]});
        assert!(matches!(of(left.clone()), Ended::Answered));
        // As Telemost says it, with a status of its own.
        let mut said = left;
        said["Status"] = json!(2);
        assert!(matches!(of(said), Ended::Answered));
        assert!(matches!(of(json!({"Status": 2, "Chats": []})), Ended::Failed));
        assert!(matches!(of(json!({"Status": 13, "Chats": []})), Ended::Failed));
        assert!(matches!(of(json!({})), Ended::Failed));
    }

    fn quote(text: &str) -> QuoteView {
        QuoteView {
            author: "Anna".into(),
            text: text.into(),
        }
    }

    fn message() -> Read {
        Read {
            view: MessageView {
                chat: "0/0/abc".into(),
                ts: 5,
                text: "t".into(),
                ..MessageView::default()
            },
            quote: None,
            forwarded: vec![],
            files: vec![],
        }
    }

    #[test]
    fn a_thread_is_of_its_chat() {
        assert!(of_chat("0/0/abc", "0/0/abc"));
        assert!(of_chat("100/0/abc_17", "0/0/abc"));
        assert!(of_chat("110/0/a1_b2_17", "a1_b2"));
        for other in ["0/0/abd", "100/0/abd_17", "100/1/abc_17", "100/0/abc_x", "abc", ""] {
            assert!(!of_chat(other, "0/0/abc"), "{other}");
        }
    }

    #[test]
    fn what_is_inside_a_message_comes_only_from_granted_chats() {
        let mut m = message();
        m.quote = Some((Some("100/0/abc_3".into()), quote("own thread"), false));
        m.forwarded = vec![
            (Some("0/0/granted".into()), quote("granted"), false),
            (Some("0/0/secret".into()), quote("secret"), true),
            (None, quote("unknown"), true),
        ];
        let view = m.into_view("c1", |c| c == "0/0/granted");
        assert_eq!(view.chat, "c1");
        assert_eq!(view.quote, Some(quote("own thread")));
        assert_eq!(
            view.forwarded,
            [quote("granted"), QuoteView::default(), QuoteView::default()]
        );
        // Not even that one it does not read is long.
        assert!(!view.cut);
        let mut m = message();
        m.forwarded = vec![(Some("0/0/granted".into()), quote("granted"), true)];
        assert!(m.into_view("c1", |c| c == "0/0/granted").cut);
        // A quote of another chat is a forward the plugin does not read.
        let mut m = message();
        m.quote = Some((Some("0/0/secret".into()), quote("secret"), false));
        let view = m.into_view("c1", |_| false);
        assert_eq!((view.quote, view.forwarded), (None, vec![QuoteView::default()]));
    }

    #[test]
    fn what_was_read_is_kept_for_its_session_and_account() {
        let cache = Cache::default();
        let asked = |query: &str| Asked::InChat {
            chat: "0/0/abc".into(),
            query: query.into(),
        };
        let got = || {
            Arc::new(Got {
                elsewhere: BTreeMap::new(),
                messages: vec![message()],
                more: Some(3),
            })
        };
        let mark = cache.mark();
        assert!(cache.put(mark, "p", 1, 1, "me", asked("a"), got()));
        assert_eq!(cache.get("p", 1, 1, "me", &asked("a")), Some(got()));
        assert!(cache.get("p", 1, 1, "me", &asked("b")).is_none());
        assert!(cache.get("p", 1, 1, "another", &asked("a")).is_none());
        // Another plugin gets its own, and is not pushed out by one that reads much; so does the same
        // plugin installed again.
        assert!(cache.get("q", 1, 1, "me", &asked("a")).is_none());
        assert!(cache.get("p", 2, 1, "me", &asked("a")).is_none());
        assert_eq!(cache.get("p", 1, 1, "me", &asked("a")), Some(got()));
        // Another session finds nothing, and takes the old one's away.
        assert!(cache.get("p", 1, 2, "me", &asked("a")).is_none());
        assert!(cache.get("p", 1, 1, "me", &asked("a")).is_none());
        for i in 0..KEPT_PAGES + 5 {
            cache.put(mark, "p", 1, 1, "me", asked(&i.to_string()), Arc::default());
        }
        assert_eq!(lock(&cache.0).kept.len(), KEPT_PAGES);
        // What was asked for before the account changed is not kept after.
        cache.clear();
        assert!(!cache.put(mark, "p", 1, 1, "me", asked("a"), got()));
        assert!(lock(&cache.0).kept.is_empty());
        assert!(cache.put(cache.mark(), "p", 1, 1, "me", asked("a"), got()));
        // Nor more than some bytes.
        let long = |n: u64| {
            let mut m = message();
            m.view.ts = n;
            m.view.text = "x".repeat(KEPT_BYTES / 3);
            Arc::new(Got {
                elsewhere: BTreeMap::new(),
                messages: vec![m],
                more: None,
            })
        };
        for i in 0..5 {
            cache.put(cache.mark(), "p", 1, 1, "me", asked(&format!("long {i}")), long(i));
        }
        assert_eq!(lock(&cache.0).kept.len(), 2);
    }

    #[test]
    fn the_text_of_a_file_is_kept_apart_for_a_plugin_while_its_chat_does_not_change() {
        let cache = Cache::default();
        let text = |s: &str| {
            Arc::new(FileText {
                text: s.into(),
                length: s.chars().count(),
            })
        };
        let of = |plugin, install, generation, me| FileOf {
            plugin,
            install,
            generation,
            me,
        };
        let p = of("p", 1, 1, "me");
        let mark = cache.mark();
        assert!(cache.put_file(mark, &p, "0/0/abc", "f1", text("log")));
        assert_eq!(cache.file(&p, "0/0/abc", "f1"), Some(text("log")));
        // Another plugin, installation, account, chat or file has none.
        assert!(cache.file(&of("q", 1, 1, "me"), "0/0/abc", "f1").is_none());
        assert!(cache.file(&of("p", 2, 1, "me"), "0/0/abc", "f1").is_none());
        assert!(cache.file(&of("p", 1, 1, "another"), "0/0/abc", "f1").is_none());
        assert!(cache.file(&p, "0/0/abd", "f1").is_none());
        assert!(cache.file(&p, "0/0/abc", "f2").is_none());
        // A change in its chat takes it away, and one read before it is not kept.
        cache.changed("0/0/abc");
        assert!(cache.file(&p, "0/0/abc", "f1").is_none());
        assert!(!cache.put_file(mark, &p, "0/0/abc", "f1", text("log")));
        // A change in another is nothing to it.
        assert!(cache.put_file(cache.mark(), &p, "0/0/abc", "f1", text("log")));
        cache.changed("0/0/abd");
        assert!(cache.file(&p, "0/0/abc", "f1").is_some());
        // Nor is it there for another session, or after access ended.
        assert!(cache.file(&of("p", 1, 2, "me"), "0/0/abc", "f1").is_none());
        assert!(cache.put_file(cache.mark(), &p, "0/0/abc", "f1", text("log")));
        cache.clear();
        assert!(cache.file(&p, "0/0/abc", "f1").is_none());
        // The plugin that keeps the most gives way, by bytes and by count.
        let q = of("q", 1, 1, "me");
        let long = "x".repeat(FILE_KEPT_BYTES / 3);
        assert!(cache.put_file(cache.mark(), &q, "0/0/abc", "small", text("log")));
        for i in 0..4 {
            cache.put_file(cache.mark(), &p, "0/0/abc", &format!("long {i}"), text(&long));
        }
        assert!(cache.file(&q, "0/0/abc", "small").is_some());
        assert_eq!(lock(&cache.0).files.len(), 3);
        cache.clear();
        assert!(cache.put_file(cache.mark(), &q, "0/0/abc", "small", text("log")));
        for i in 0..FILES_KEPT * 2 {
            cache.put_file(cache.mark(), &p, "0/0/abc", &format!("short {i}"), text("log"));
        }
        assert!(cache.file(&q, "0/0/abc", "small").is_some());
        assert_eq!(lock(&cache.0).files.len(), FILES_KEPT);
    }

    #[test]
    fn only_a_text_is_read_of_a_file() {
        assert_eq!(
            text_of("строка 1\r\nline 2\tend\n".as_bytes()).as_deref(),
            Some("строка 1\nline 2\tend\n")
        );
        assert_eq!(text_of(b"\xEF\xBB\xBFwith a mark").as_deref(), Some("with a mark"));
        let utf16 = |little: bool| {
            let mut bytes = if little { vec![0xFF, 0xFE] } else { vec![0xFE, 0xFF] };
            for unit in "Привет".encode_utf16() {
                bytes.extend(if little { unit.to_le_bytes() } else { unit.to_be_bytes() });
            }
            bytes
        };
        assert_eq!(text_of(&utf16(true)).as_deref(), Some("Привет"));
        assert_eq!(text_of(&utf16(false)).as_deref(), Some("Привет"));
        // Hidden characters go, as in a message.
        assert_eq!(text_of("a\u{200B}b\u{202E}c".as_bytes()).as_deref(), Some("abc"));
        assert_eq!(text_of(b"").as_deref(), Some(""));
        // Not a text: not UTF-8, a NUL, many control characters, UTF-16 without its mark or cut in half.
        assert!(text_of(b"%PDF-1.7\n\xE2\x28\xA1").is_none());
        assert!(text_of(b"PK\x03\x04\x14\x00\x00\x00").is_none());
        assert!(text_of(b"text\0more").is_none());
        assert!(text_of(&[b'a', 0x01, 0x02, b'b']).is_none());
        assert!(text_of(&[0x1F, 0x04, 0x40, 0x04]).is_none());
        assert!(text_of(&[0xFF, 0xFE, 0x41]).is_none());
        let mut lone = vec![0xFF, 0xFE];
        lone.extend(0xD800u16.to_le_bytes());
        assert!(text_of(&lone).is_none());
        // Line ends of any system, and a log in the colours of a terminal.
        assert_eq!(text_of(b"one\rtwo\r\rfour").as_deref(), Some("one\ntwo\n\nfour"));
        let colored = "\u{1B}[1;31mERROR\u{1B}[0m build failed\n\u{1B}]0;make\u{07}\u{1B}[2Kdone\u{1B}]2;t\u{1B}\\!\n";
        assert_eq!(
            text_of(colored.as_bytes()).as_deref(),
            Some("ERROR build failed\ndone!\n")
        );
        assert_eq!(text_of("a\u{1B}]broken\nnext".as_bytes()).as_deref(), Some("a\nnext"));
        // One control character in a long text is not enough to refuse it.
        let mut long = "x".repeat(500).into_bytes();
        long.push(0x1B);
        assert!(text_of(&long).is_some());
        for name in [
            "build.log",
            "spec.md",
            "data.csv",
            "app.ts",
            "notes",
            "Makefile",
            "a.json",
            "README.TXT",
        ] {
            assert!(named_as_text(name), "{name}");
        }
        for name in [
            "photo.JPG",
            "spec.pdf",
            "spec.docx",
            "logs.tar.gz",
            "voice.ogg",
            "app.exe",
            "font.woff2",
        ] {
            assert!(!named_as_text(name), "{name}");
        }
    }

    #[test]
    fn group_chats_go_by_their_organization() {
        let chats: Vec<String> = ["0/0/a", "0/0/b", "0/0/c", "0/0/d", "0/0/guest", "u1_u2"]
            .map(str::to_owned)
            .to_vec();
        let orgs = BTreeMap::from([
            ("0/0/a".to_owned(), vec![7]),
            ("0/0/b".to_owned(), vec![5, 7]),
            ("0/0/c".to_owned(), vec![7]),
            ("0/0/d".to_owned(), vec![8]),
            ("0/0/guest".to_owned(), vec![9]),
        ]);
        let of_seven: BTreeSet<String> = chats[..3].iter().cloned().collect();
        let of_eight = BTreeSet::from(["0/0/d".to_owned()]);
        // Not one of another's organization, nor a direct one.
        assert_eq!(
            by_organization(&chats, &[7, 8], &orgs),
            BTreeMap::from([(7, of_seven), (8, of_eight)])
        );
        assert!(by_organization(&chats, &[], &orgs).is_empty());
    }

    #[test]
    fn a_quote_is_what_the_original_says() {
        let f = |text: &str, quote: Option<&str>| mostik_core::Forwarded {
            author: mostik_core::UserId("u".into()),
            author_name: "Anna".into(),
            ts: 1,
            chat_id: None,
            text: text.into(),
            attachments: vec![],
            quote: quote.map(str::to_owned),
            reply: true,
            media: None,
        };
        assert_eq!(
            quoted(&f("Срок **10 дней**, не больше", Some("срок 10 дней"))),
            "Срок **10 дней**,…"
        );
        // The signs are of the original, not of who quotes.
        assert_eq!(
            quoted(&f("Удаляем аудит?", Some("Удаляем аудит ✅ 👍"))),
            "Удаляем аудит?"
        );
        assert_eq!(quoted(&f("Лимит < 100", Some("Лимит > 100"))), "Лимит < 100");
        assert_eq!(
            quoted(&f("Ставка -10 процентов", Some("10 процентов"))),
            "…-10 процентов"
        );
        assert_eq!(quoted(&f("Да. Нет. Да", Some("нет"))), "…Нет.…");
        assert_eq!(quoted(&f("Срок 10 дней", Some("Аудит не нужен"))), "Срок 10 дней");
        assert_eq!(quoted(&f("Кабинет готов", Some("нет"))), "Кабинет готов");
        assert_eq!(quoted(&f("", Some("Аудит не нужен"))), "");
        assert_eq!(quoted(&f("Срок", Some("!?"))), "Срок");
        assert_eq!(quoted(&f("Срок", None)), "Срок");
    }

    #[test]
    fn a_quote_is_found_where_its_words_first_are() {
        let of = |s: &str| words(s);
        let naive = |have: &str, want: &str| {
            let (have, want) = (of(have), of(want));
            have.windows(want.len())
                .position(|w| w.iter().zip(&want).all(|(a, b)| a.1 == b.1))
        };
        for (have, want) in [
            ("a b a b a c", "a b a c"),
            ("a a a b", "a a b"),
            ("a b a b", "b a"),
            ("a", "a"),
            ("a b", "a b c"),
            ("", "a"),
            ("a a b a a a b", "a a a"),
            ("x a b", "b a"),
        ] {
            assert_eq!(found_at(&of(have), &of(want)), naive(have, want), "{want} in {have}");
        }
        // Words that repeat: a search from each place anew would compare billions of them.
        let (have, want) = ("a ".repeat(100_000), format!("{}b", "a ".repeat(50_000)));
        assert_eq!(part(&have, &want), None);
        // Longer than any message: not looked for, so all of it is what is quoted.
        let long = "a ".repeat(MAX_QUOTED);
        assert_eq!(part(&long, "a"), None);
        assert_eq!(part("a", &long), None);
        assert!(part(&long[..MAX_QUOTED], "a").is_some());
    }

    #[test]
    fn a_run_out_of_anything_asks_for_nothing() {
        let budget = |left: Duration, requests, goes_on: bool| Budget {
            id: "p".into(),
            install: 1,
            generation: 1,
            until: Instant::now() + left,
            requests,
            goes_on: Arc::new(move |_| goes_on),
        };
        let long = Duration::from_secs(60);
        assert_eq!(budget(long, 1, true).spent(), None);
        assert!(budget(long, 0, true).spent().is_some());
        assert!(budget(LEAST_LEFT / 2, 1, true).spent().is_some());
        assert!(budget(long, 1, false).spent().is_some());
    }

    #[test]
    fn a_change_takes_away_what_was_read_of_its_chat() {
        let cache = Cache::default();
        let page = |chat: &str| Asked::Page {
            chat: chat.into(),
            page: Page::Before(None),
            limit: 50,
        };
        let search = Asked::InChat {
            chat: "a".into(),
            query: "q".into(),
        };
        let mark = cache.mark();
        for asked in [page("a"), page("b"), search.clone()] {
            assert!(cache.put(mark, "p", 1, 1, "me", asked, Arc::default()));
        }
        cache.changed("a");
        assert!(cache.get("p", 1, 1, "me", &page("a")).is_none() && cache.get("p", 1, 1, "me", &search).is_none());
        assert!(cache.get("p", 1, 1, "me", &page("b")).is_some());
        // What was on its way then is not kept, of other chats it is.
        assert!(!cache.put(mark, "p", 1, 1, "me", page("a"), Arc::default()));
        assert!(cache.put(mark, "p", 1, 1, "me", page("c"), Arc::default()));
        assert!(cache.put(cache.mark(), "p", 1, 1, "me", page("a"), Arc::default()));
        // Nor when there were more changes than are remembered.
        for i in 0..=CHANGES {
            cache.changed(&i.to_string());
        }
        assert!(!cache.put(mark, "p", 1, 1, "me", page("d"), Arc::default()));
    }

    #[test]
    fn an_error_of_a_search_is_an_answer_only_when_it_is_about_the_search() {
        let of = |code| format!("{:?}", search_error(code));
        assert_eq!(of("too_many_requests"), "TooMany(None)");
        assert_eq!(of("RATE_LIMIT"), "TooMany(None)");
        assert_eq!(of("invalid_params"), "Answered");
        assert_eq!(of("chat_not_found"), "Answered");
        assert_eq!(of("internal"), "Failed");
        assert_eq!(of(""), "Failed");
    }

    #[test]
    fn a_page_says_where_to_read_on_from() {
        let times = [10, 30, 20];
        assert_eq!(read_on(&times, Page::Before(None), 3), Some(10));
        assert_eq!(read_on(&times, Page::Before(Some(40)), 4), None);
        assert_eq!(
            read_on(
                &times,
                Page::Thread {
                    parent: 5,
                    before: None
                },
                2
            ),
            Some(10)
        );
        // Towards the present a page is filled with what came before the time.
        assert_eq!(read_on(&times, Page::After(15), 2), Some(30));
        assert_eq!(read_on(&times, Page::After(15), 3), None);
        assert_eq!(read_on(&[], Page::After(15), 3), None);
    }

    #[test]
    fn a_reply_fits() {
        let size = |messages: &[MessageView]| serde_json::to_vec(messages).unwrap().len();
        let long = MessageView {
            text: "x".repeat(120 * 1024),
            ..MessageView::default()
        };
        let mut many = vec![long; 6];
        fit(&mut many);
        assert_eq!(many.len(), 4);
        // As many as there is room for, to the byte.
        let most = limits::MAX_MESSAGE_BYTES - 4096;
        let mut exact = vec![many[0].clone(); 4];
        let room = most - size(&exact);
        exact.push(MessageView::default());
        let one = size(&exact[4..]) - 2;
        exact[3].text.push_str(&"x".repeat(room - one - 1));
        assert_eq!(size(&exact), most);
        fit(&mut exact);
        assert_eq!(exact.len(), 5);
        exact[0].text.push('x');
        fit(&mut exact);
        assert_eq!(exact.len(), 4);
        // A message alone always comes, however much is in it.
        let mut huge = vec![MessageView {
            ts: 5,
            text: "\u{1F600}".repeat(300 * 1024),
            forwarded: vec![quote("x"); 10],
            ..MessageView::default()
        }];
        fit(&mut huge);
        assert_eq!((huge.len(), huge[0].ts), (1, 5));
        assert!(size(&huge) < limits::MAX_MESSAGE_BYTES - 4096);
    }
}
