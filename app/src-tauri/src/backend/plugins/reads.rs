//! What plugins read of Telemost: pages of a chat and of a thread, and a search in some chats.
//! Every request goes through the [`Gate`](super::gate::Gate); what came is kept for a short while,
//! so the same page asked for again (by tools called at once, say) costs no request. The grants are
//! checked by the caller, before and after: nothing here decides who may read what.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use mostik_core::{Media, Message, User};
use mostik_plugin_api::{MemberView, MessageView, QuoteView, ReactionView, limits};
use mostik_yandex::convert;
use mostik_yandex::web::{WebClient, WebError};
use mostik_yandex::wire::HistoryRequest;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use super::gate::Ended;
use super::{READ_TIMEOUT, clean, dir, lock, message_view, one_line};
use crate::backend::{AppState, Live, live, rpc_ok};

/// How long what was read may be given again without asking Telemost. Short, though what the app
/// hears of a change in goes at once ([`Cache::changed`]): it does not hear of all.
const KEPT_FOR: Duration = Duration::from_secs(60);
const KEPT_PAGES: usize = 64;
/// The last changes heard of that are remembered, for what is on its way.
const CHANGES: usize = 256;
/// The most of it, in bytes of its texts.
const KEPT_BYTES: usize = 4 * 1024 * 1024;

/// The least time a run has left for a request to be made: one cut short is spent for nothing.
const LEAST_LEFT: Duration = Duration::from_millis(1500);

/// The most messages one search request asks for in an organization, and in one chat.
const ORG_FOUND: u32 = 100;
const CHAT_FOUND: u32 = 20;
/// The fewest chats of an organization searched by its own search. That one takes a request for all
/// of them and gives the newest of the whole organization, those of other chats among them, so a
/// few chats are asked one by one.
const CHATS_TOGETHER: usize = 3;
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
    Page {
        chat: String,
        page: Page,
        limit: u16,
    },
    InChat {
        chat: String,
        query: String,
    },
    /// Only what is of `chats` is taken.
    InOrg {
        org: u64,
        chats: BTreeSet<String>,
        query: String,
    },
}

impl Asked {
    /// The chats it is about, by Telemost's IDs.
    fn chats(&self) -> Vec<&str> {
        match self {
            Asked::Page { chat, .. } | Asked::InChat { chat, .. } => vec![chat],
            Asked::InOrg { chats, .. } => chats.iter().map(String::as_str).collect(),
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
        let inside = |(_, q): &(Option<String>, QuoteView)| q.author.len() + q.text.len();
        self.messages
            .iter()
            .map(|m| {
                let files: usize = m.view.files.iter().map(String::len).sum();
                let quoted: usize = m.quote.iter().chain(&m.forwarded).map(inside).sum();
                200 + m.view.text.len() + files + quoted
            })
            .sum()
    }
}

/// A message as read, its chat by Telemost's ID, and what is inside it by the chats it is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Read {
    pub(super) view: MessageView,
    quote: Option<(Option<String>, QuoteView)>,
    forwarded: Vec<(Option<String>, QuoteView)>,
}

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
        } = self;
        let own = std::mem::replace(&mut view.chat, seen.to_owned());
        let may = |origin: &Option<String>| origin.as_deref().is_some_and(|o| of_chat(o, &own) || granted(o));
        let hidden = || QuoteView::default();
        match quote {
            Some((origin, q)) if may(&origin) => view.quote = Some(q),
            Some(_) => view.forwarded.push(hidden()),
            None => {}
        }
        view.forwarded.extend(
            forwarded
                .into_iter()
                .map(|(origin, q)| if may(&origin) { q } else { hidden() }),
        );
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

struct Kept {
    at: Instant,
    /// The plugin it was read for: how fast another gets the same would tell it what this one reads.
    plugin: String,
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
    }

    /// What was kept too long goes.
    fn purge(&self) {
        let now = Instant::now();
        lock(&self.0).kept.retain(|k| now.duration_since(k.at) < KEPT_FOR);
    }

    /// Something in `chat` (by Telemost's ID) is new, edited or gone: what was read of it goes.
    pub(super) fn changed(&self, chat: &str) {
        let mut pages = lock(&self.0);
        pages.kept.retain(|k| !k.asked.chats().contains(&chat));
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

    fn get(&self, plugin: &str, generation: u64, me: &str, asked: &Asked) -> Option<Arc<Got>> {
        let mut pages = lock(&self.0);
        let now = Instant::now();
        pages
            .kept
            .retain(|k| k.generation == generation && now.duration_since(k.at) < KEPT_FOR);
        let of = |k: &&Kept| k.plugin == plugin && k.me == me && &k.asked == asked;
        pages.kept.iter().find(of).map(|k| k.got.clone())
    }

    /// Keeps what was asked for at `mark`; whether it did. Not when it changed on the way.
    fn put(&self, mark: Mark, plugin: &str, generation: u64, me: &str, asked: Asked, got: Arc<Got>) -> bool {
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
    /// What is for the user alone (see [`super::hints`]): how many matches there were in chats not
    /// searched, and by the organization the group chats searched one by one.
    pub(super) elsewhere: BTreeMap<String, u32>,
    pub(super) alone: Vec<(u64, BTreeSet<String>)>,
}

/// How a read is made: in which session, how long it may wait, and how many requests are left to
/// it; each made is taken off.
#[derive(Clone)]
pub(super) struct Budget {
    /// The plugin it is for.
    pub(super) id: String,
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
            return Some("the call was given up, or what it may read has ended");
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

/// Searches `chats` for `query` with as few requests as can be: chats of one organization together,
/// when they are some, the others by themselves. A chat there is no request left for is not
/// searched, and said to be so.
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
    let (together, apart, alone) = {
        let sh = live.shared.lock().map_err(|e| e.to_string())?;
        by_organization(chats, &sh.orgs, &sh.chat_orgs)
    };
    let mut found = Found {
        alone: alone.into_iter().collect(),
        ..Found::default()
    };
    let mut refused = None;
    for (org, chats) in together {
        // Always: there are those of the whole organization in what it gives, and whether that was
        // all of them would tell of chats not granted.
        found.partial = true;
        let asked = Asked::InOrg {
            org,
            chats: chats.clone(),
            query: query.to_owned(),
        };
        match ask(app, &live, app.state::<AppState>().plugins.kept.mark(), budget, asked).await {
            Ok(got) => {
                found.messages.extend(got.messages.iter().cloned());
                for (chat, n) in &got.elsewhere {
                    *found.elsewhere.entry(chat.clone()).or_default() += n;
                }
            }
            Err(e) => {
                found.failed.extend(chats);
                refused = Some(e);
            }
        }
    }
    for chat in apart {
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
                found.failed.push(chat);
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
    found.messages.sort_by(|a, b| b.view.ts.cmp(&a.view.ts));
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
    let asked = Asked::InOrg {
        org,
        chats,
        query: query.to_owned(),
    };
    let got = ask(app, &live, app.state::<AppState>().plugins.kept.mark(), budget, asked).await?;
    Ok(got.elsewhere.clone())
}

type ByOrganization = BTreeMap<u64, BTreeSet<String>>;

/// The chats to search together, by the organization, and those to search one by one: direct ones, of
/// no organization of the user's that is known, or too few of it; and those few, by it.
fn by_organization(
    chats: &[String],
    mine: &[u64],
    orgs: &BTreeMap<String, Vec<u64>>,
) -> (ByOrganization, Vec<String>, ByOrganization) {
    let mut together: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    let mut apart = vec![];
    for chat in chats {
        let org = orgs.get(chat).into_iter().flatten().find(|o| mine.contains(o));
        match org {
            Some(org) if !mostik_core::ChatId(chat.clone()).is_personal() => {
                together.entry(*org).or_default().insert(chat.clone());
            }
            _ => apart.push(chat.clone()),
        }
    }
    let (together, few): (ByOrganization, ByOrganization) =
        together.into_iter().partition(|(_, of)| of.len() >= CHATS_TOGETHER);
    apart.extend(few.values().flatten().cloned());
    (together, apart, few)
}

/// Only a chat that is still the user's (not one left since the grant), and never the service one.
fn own_chat(live: &Live, chat: &str) -> Result<(), String> {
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
    if let Some(kept) = state.plugins.kept.get(&budget.id, generation, &live.me.0, &asked) {
        return Ok(kept);
    }
    if matches!(asked, Asked::InChat { .. } | Asked::InOrg { .. }) && !live.web.has_token() {
        let token = async {
            match live.web.fetch_token().await {
                Ok(()) => (Ended::Answered, Ok(())),
                Err(e) => failure(e),
            }
        };
        through(app, budget, &asked, token).await?;
    }
    let mut got = through(app, budget, &asked, request(live, &asked)).await;
    // The token was an old one: another request, with a new token.
    if matches!(&got, Err(e) if e == STALE) && budget.requests > 1 {
        let token = async {
            match live.web.fetch_token().await {
                Ok(()) => (Ended::Answered, Ok(())),
                Err(e) => failure(e),
            }
        };
        through(app, budget, &asked, token).await?;
        got = through(app, budget, &asked, async {
            match request(live, &asked).await {
                // Not the token then: Telemost does not take the request.
                (_, Err(e)) if e == STALE => (Ended::TooMany(None), Err("Telemost refuses the request".to_owned())),
                answer => answer,
            }
        })
        .await;
    }
    let got = Arc::new(got?);
    // Kept for this session and account only: ones that ended meanwhile keep nothing for the next.
    let kept = &state.plugins.kept;
    if state.session.is_current(generation) && kept.put(mark, &budget.id, generation, &live.me.0, asked, got.clone()) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(KEPT_FOR + Duration::from_secs(1)).await;
            app.state::<AppState>().plugins.kept.purge();
        });
    }
    Ok(got)
}

/// One request for `asked` through the gate, off the budget.
async fn through<T>(
    app: &AppHandle,
    budget: &mut Budget,
    asked: &Asked,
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
    let goes_on = || asked.chats().into_iter().any(|c| (budget.goes_on)(Some(c)));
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

/// The people in group `chat`: one request, whatever it brings.
pub(super) async fn members(
    app: &AppHandle,
    budget: &mut Budget,
    chat: &str,
) -> Result<(Vec<MemberView>, bool), String> {
    if let Some(why) = budget.spent() {
        return Err(why.to_owned());
    }
    let live = live(&app.state::<AppState>()).await?;
    let request = async {
        let params = json!({ "chat_id": chat, "limit": limits::MAX_MEMBERS + 1 });
        let mut web = live.web.clone_light();
        let v = match tokio::time::timeout(READ_TIMEOUT, web.rpc_unrepeated("get_chat_members", params)).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return failure(e),
            Err(_) => return (Ended::Failed, Err("Telemost did not answer in time".to_owned())),
        };
        if rpc_ok(&v).is_err() {
            let code = v.pointer("/data/code").and_then(Value::as_str).unwrap_or_default();
            let how = search_error(code);
            return (how, Err(said(how)));
        }
        (Ended::Answered, Ok(convert::members(&v)))
    };
    let dir = dir(app)?;
    let state = app.state::<AppState>();
    let gate = &state.plugins.gate;
    let wait = budget.left().saturating_sub(LEAST_LEFT);
    let found = gate
        .pass(
            &dir,
            state.plugins.asker(&budget.id),
            wait,
            WebClient::throttled,
            || (budget.goes_on)(Some(chat)),
            request,
        )
        .await
        .map_err(|refused| refused.to_string())?;
    budget.requests -= 1;
    let found = found?;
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
    let params = |query: &str, limit: u32| json!({ "query": query, "entities": ["messages"], "limit": limit });
    match asked {
        Asked::Page { chat, page, limit } => history(live, chat, *page, *limit).await,
        Asked::InChat { chat, query } => {
            let mut params = params(query, CHAT_FOUND);
            params["chat_id"] = json!(chat);
            found(live, params, |c| c == chat).await
        }
        Asked::InOrg { org, chats, query } => {
            let mut params = params(query, ORG_FOUND);
            params["organization_id"] = json!(org);
            found(live, params, |c| chats.contains(c)).await
        }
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
    if body.get("Chats").is_none() {
        // The status of an error answer is as gRPC's: 8 is "too much asked", 3, 5 and 7 that there is
        // no such chat or thread for the user, which says nothing of Telemost.
        let how = match body.get("Status").and_then(Value::as_u64) {
            Some(8 | 429) => Ended::TooMany(None),
            Some(3 | 5 | 7) => Ended::Answered,
            _ => Ended::Failed,
        };
        return (how, Err("Telemost did not return the history".into()));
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
    messages.sort_by(|a, b| b.ts.cmp(&a.ts));
    // No more than asked for, whatever the server sent: the grant's budget counts these. After a
    // time, the first ones.
    if matches!(page, Page::After(_)) {
        let extra = messages.len().saturating_sub(usize::from(limit));
        messages.drain(..extra);
    }
    messages.truncate(usize::from(limit));
    let messages = read(live, &messages, &data.users);
    let elsewhere = BTreeMap::new();
    (
        Ended::Answered,
        Ok(Got {
            messages,
            more,
            elsewhere,
        }),
    )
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

async fn found(live: &Live, params: Value, wanted: impl Fn(&str) -> bool) -> Answer {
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
    let more = total
        .map_or(given >= CHAT_FOUND as usize, |t| t > given as u64)
        .then_some(0);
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
                (
                    origin,
                    QuoteView {
                        author,
                        text: clean(&text, MAX_INSIDE),
                    },
                )
            };
            Read {
                quote: m.forwarded.iter().find(|f| f.reply).map(inside),
                forwarded: m
                    .forwarded
                    .iter()
                    .filter(|f| !f.reply)
                    .take(MAX_FORWARDED)
                    .map(inside)
                    .collect(),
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

/// Where `text` has the words of `fragment`, with the signs at them.
fn part(text: &str, fragment: &str) -> Option<std::ops::Range<usize>> {
    let (have, want) = (words(text), words(fragment));
    if want.is_empty() {
        return None;
    }
    let found = have.windows(want.len()).find(|w| {
        let same = |(a, b): (&(_, String), &(_, String))| a.1 == b.1;
        w.iter().zip(&want).all(same)
    })?;
    let sign = |c: &char| !c.is_alphanumeric() && !c.is_whitespace();
    let (first, last) = (found.first()?.0.start, found.last()?.0.end);
    let before: usize = text[..first].chars().rev().take_while(sign).map(char::len_utf8).sum();
    let after: usize = text[last..].chars().take_while(sign).map(char::len_utf8).sum();
    Some(first - before..last + after)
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

/// The size of a reply with `messages`, as JSON.
pub(super) fn size(messages: &[MessageView]) -> usize {
    serde_json::to_vec(messages).map_or(usize::MAX, |v| v.len())
}

/// Takes messages off the end until they fit into one reply to a plugin. One message always does:
/// the texts in it are bounded, and one that is still too long is cut, so no message makes a page
/// read as the end of the chat.
pub(super) fn fit(messages: &mut Vec<MessageView>) {
    let most = limits::MAX_MESSAGE_BYTES - 4096;
    while messages.len() > 1 && size(messages) > most {
        messages.pop();
    }
    if size(messages) > most
        && let Some(m) = messages.first_mut()
    {
        m.forwarded.clear();
        m.quote = None;
        m.files.clear();
        m.reactions.clear();
        m.text = clean(&m.text, 20_000);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        m.quote = Some((Some("100/0/abc_3".into()), quote("own thread")));
        m.forwarded = vec![
            (Some("0/0/granted".into()), quote("granted")),
            (Some("0/0/secret".into()), quote("secret")),
            (None, quote("unknown")),
        ];
        let view = m.into_view("c1", |c| c == "0/0/granted");
        assert_eq!(view.chat, "c1");
        assert_eq!(view.quote, Some(quote("own thread")));
        assert_eq!(
            view.forwarded,
            [quote("granted"), QuoteView::default(), QuoteView::default()]
        );
        // A quote of another chat is a forward the plugin does not read.
        let mut m = message();
        m.quote = Some((Some("0/0/secret".into()), quote("secret")));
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
        assert!(cache.put(mark, "p", 1, "me", asked("a"), got()));
        assert_eq!(cache.get("p", 1, "me", &asked("a")), Some(got()));
        assert!(cache.get("p", 1, "me", &asked("b")).is_none());
        assert!(cache.get("p", 1, "another", &asked("a")).is_none());
        // Another plugin gets its own, and is not pushed out by one that reads much.
        assert!(cache.get("q", 1, "me", &asked("a")).is_none());
        // Another session finds nothing, and takes the old one's away.
        assert!(cache.get("p", 2, "me", &asked("a")).is_none());
        assert!(cache.get("p", 1, "me", &asked("a")).is_none());
        for i in 0..KEPT_PAGES + 5 {
            cache.put(mark, "p", 1, "me", asked(&i.to_string()), Arc::default());
        }
        assert_eq!(lock(&cache.0).kept.len(), KEPT_PAGES);
        // What was asked for before the account changed is not kept after.
        cache.clear();
        assert!(!cache.put(mark, "p", 1, "me", asked("a"), got()));
        assert!(lock(&cache.0).kept.is_empty());
        assert!(cache.put(cache.mark(), "p", 1, "me", asked("a"), got()));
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
            cache.put(cache.mark(), "p", 1, "me", asked(&format!("long {i}")), long(i));
        }
        assert_eq!(lock(&cache.0).kept.len(), 2);
    }

    #[test]
    fn chats_are_searched_together_by_their_organization() {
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
        let (together, apart, few) = by_organization(&chats, &[7, 8], &orgs);
        let of_seven: BTreeSet<String> = chats[..3].iter().cloned().collect();
        assert_eq!(together, BTreeMap::from([(7, of_seven)]));
        // A lone chat of an organization, one of another's, a direct one.
        assert_eq!(apart, ["0/0/guest", "u1_u2", "0/0/d"]);
        assert_eq!(few, BTreeMap::from([(8, BTreeSet::from(["0/0/d".to_owned()]))]));
        let (together, apart, _) = by_organization(&chats, &[], &orgs);
        assert!(together.is_empty() && apart.len() == chats.len());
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
    fn a_run_out_of_anything_asks_for_nothing() {
        let budget = |left: Duration, requests, goes_on: bool| Budget {
            id: "p".into(),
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
        let both = Asked::InOrg {
            org: 1,
            chats: BTreeSet::from(["a".to_owned(), "b".to_owned()]),
            query: "q".into(),
        };
        let mark = cache.mark();
        for asked in [page("a"), page("b"), both.clone()] {
            assert!(cache.put(mark, "p", 1, "me", asked, Arc::default()));
        }
        cache.changed("a");
        assert!(cache.get("p", 1, "me", &page("a")).is_none() && cache.get("p", 1, "me", &both).is_none());
        assert!(cache.get("p", 1, "me", &page("b")).is_some());
        // What was on its way then is not kept, of other chats it is.
        assert!(!cache.put(mark, "p", 1, "me", page("a"), Arc::default()));
        assert!(cache.put(mark, "p", 1, "me", page("c"), Arc::default()));
        assert!(cache.put(cache.mark(), "p", 1, "me", page("a"), Arc::default()));
        // Nor when there were more changes than are remembered.
        for i in 0..=CHANGES {
            cache.changed(&i.to_string());
        }
        assert!(!cache.put(mark, "p", 1, "me", page("d"), Arc::default()));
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
        let long = MessageView {
            text: "x".repeat(60 * 1024),
            ..MessageView::default()
        };
        let mut many = vec![long; 6];
        fit(&mut many);
        assert_eq!(many.len(), 4);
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
