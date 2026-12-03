//! An agent asks the user for access to chats, by a tool that says it may (`ToolDecl::asks_access`). It
//! says what it looks for and why; the user picks the chats in Mostik, or refuses, and what they pick is
//! given as any access is, in a window of the system. The agent learns only what was given: never whether
//! a chat fits its words, nor that there are any.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex as StdMutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use mostik_ipc::cmd::{self, Args, NumberArgs, Out};
use mostik_ipc::plugins::{AccessAsk, ChatRight};
use mostik_plugin_api::AccessRequest;
use mostik_yandex::clock;
use tauri::{AppHandle, Manager};
use tokio::sync::watch;

use super::sends::Caller;
use super::{ForAgent, audit_in, changed, lock, seen_as, short, stopped, t};
use crate::backend::AppState;

/// How long a request waits for the user's word, and the agent's call for what becomes of it.
const WAITS: Duration = Duration::from_secs(600);
const CALL_WAITS: Duration = Duration::from_secs(35);
/// The most that wait at once, of all plugins.
const MOST_WAITING: usize = 3;
/// How many are put to the user in [`ASKS_TIME`], of one plugin and of all.
const ASKS_TIME: Duration = Duration::from_secs(600);
const ASKS_OF_ONE: usize = 3;
const ASKS: usize = 5;
/// After a refusal none of the plugin's is put to the user for this long, twice as long each time.
const PAUSE: Duration = Duration::from_secs(300);
const LONGEST_PAUSE: Duration = Duration::from_secs(3600);
/// How long the same request again is the same one once it was answered.
const REMEMBERED: Duration = Duration::from_secs(900);
/// The most chats the agent is told of.
const MOST_TOLD: usize = 50;

/// What became of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Became {
    Waits,
    /// The chats given, a line of each.
    Given(Vec<String>),
    Refused,
    /// Nothing came of it, and why.
    Not(String),
}

#[derive(Clone)]
struct Ask {
    id: String,
    install: u64,
    generation: u64,
    agent: ForAgent,
    client: String,
    plugin: String,
    request: AccessRequest,
}

impl Ask {
    /// The same request again of the same agent has the same key.
    fn key(&self) -> String {
        let r = &self.request;
        serde_json::json!([
            self.agent.number,
            self.id,
            self.install,
            r.looking_for,
            r.why,
            r.read,
            r.write
        ])
        .to_string()
    }

    fn is_of(&self, id: &str, install: u64) -> bool {
        self.id == id && self.install == install
    }
}

struct Waiting {
    number: u64,
    ask: Ask,
    until: Instant,
}

struct Remembered {
    key: String,
    /// The plugin it is of.
    id: String,
    at: Instant,
    tell: watch::Sender<Became>,
}

#[derive(Default)]
struct Inner {
    last: u64,
    waiting: VecDeque<Waiting>,
    remembered: VecDeque<Remembered>,
    /// When requests were put to the user, with their plugins.
    asked: VecDeque<(Instant, String)>,
    refusals: BTreeMap<String, Refusal>,
}

/// The user refused requests of a plugin: how many one after another, and until when none is put.
#[derive(Debug, Clone, Copy)]
struct Refusal {
    times: u32,
    until: Instant,
    until_ms: u64,
}

/// Why the user is not asked now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pause {
    Refused,
    Full,
    Often,
}

impl Inner {
    fn became(&mut self, key: &str, what: Became) {
        if let Some(r) = self.remembered.iter_mut().rev().find(|r| r.key == key) {
            r.at = Instant::now();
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
            self.became(&w.ask.key(), Became::Not(not_answered.to_owned()));
        }
        self.remembered.retain(|r| match &*r.tell.borrow() {
            Became::Waits => true,
            Became::Not(_) => false,
            Became::Given(_) | Became::Refused => now.duration_since(r.at) < REMEMBERED,
        });
        self.refusals.retain(|_, r| now < r.until + LONGEST_PAUSE);
    }

    /// Whether the user may be asked about one of plugin `id` by connection `number` now, else why not.
    fn may_ask(&mut self, id: &str, number: u64, now: Instant) -> Result<(), Pause> {
        if self.refusals.get(id).is_some_and(|r| now < r.until) {
            return Err(Pause::Refused);
        }
        let its = |w: &Waiting| w.ask.id == id || w.ask.agent.number == number;
        if self.waiting.len() >= MOST_WAITING || self.waiting.iter().any(its) {
            return Err(Pause::Full);
        }
        while self
            .asked
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > ASKS_TIME)
        {
            self.asked.pop_front();
        }
        let of_one = self.asked.iter().filter(|(_, of)| of == id).count();
        if of_one >= ASKS_OF_ONE || self.asked.len() >= ASKS {
            return Err(Pause::Often);
        }
        self.asked.push_back((now, id.to_owned()));
        Ok(())
    }

    fn refused(&mut self, id: &str, now: Instant) {
        let times = self.refusals.get(id).map_or(0, |r| r.times);
        let pause = (PAUSE * 2u32.saturating_pow(times.min(8))).min(LONGEST_PAUSE);
        self.refusals.insert(
            id.to_owned(),
            Refusal {
                times: times.saturating_add(1),
                until: now + pause,
                until_ms: clock::now_ms() + pause.as_millis() as u64,
            },
        );
    }

    /// What was answered about plugin `id` as `gone` says is asked anew.
    fn forget(&mut self, id: &str, gone: impl Fn(&Became) -> bool) {
        self.remembered.retain(|r| r.id != id || !gone(&r.tell.borrow()));
    }

    fn take(&mut self, number: u64) -> Option<Ask> {
        let at = self.waiting.iter().position(|w| w.number == number)?;
        self.waiting.remove(at).map(|w| w.ask)
    }
}

/// See the module.
#[derive(Default)]
pub(super) struct Asks(StdMutex<Inner>);

impl Asks {
    /// The session ended: nothing of it waits or is remembered. The limits stay.
    pub(super) fn end(&self) {
        let mut inner = lock(&self.0);
        for w in std::mem::take(&mut inner.waiting) {
            inner.became(&w.ask.key(), Became::Not("the session ended".into()));
        }
        inner.remembered.clear();
    }

    /// Agent connection `number` is gone, with what it waits for; whether there was anything.
    pub(super) fn agent_gone(&self, number: u64) -> bool {
        let mut inner = lock(&self.0);
        let (gone, rest): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut inner.waiting)
            .into_iter()
            .partition(|w| w.ask.agent.number == number);
        inner.waiting = rest;
        for w in &gone {
            inner.became(&w.ask.key(), Became::Not("the agent disconnected".into()));
        }
        !gone.is_empty()
    }

    /// The user lets agents ask for plugin `id` again, for what they refused too.
    pub(super) fn may_ask(&self, id: &str) {
        let mut inner = lock(&self.0);
        inner.refusals.remove(id);
        inner.forget(id, |b| *b == Became::Refused);
    }

    /// The user took access away from plugin `id`: what they gave it by a request may be asked for again.
    pub(super) fn revoked(&self, id: &str) {
        lock(&self.0).forget(id, |b| matches!(b, Became::Given(_)));
    }

    /// Until when nothing is asked for a plugin, by the plugins whose requests the user refused lately.
    pub(super) fn refused_until(&self) -> BTreeMap<String, u64> {
        let now = Instant::now();
        let inner = lock(&self.0);
        let left = inner.refusals.iter().filter(|(_, r)| r.until > now);
        left.map(|(id, r)| (id.clone(), r.until_ms)).collect()
    }
}

fn not_answered(app: &AppHandle) -> String {
    t(
        app,
        "пользователь не ответил за 10 минут".into(),
        "the user did not answer within 10 minutes".into(),
    )
}

/// Why nothing comes of `ask` any more, when nothing does.
fn stops(app: &AppHandle, ask: &Ask) -> Option<&'static str> {
    stopped(app, &ask.id, ask.install, ask.generation, Some(&ask.agent))
}

/// The requests that wait for the user's word and may still be given, for the page.
pub(super) fn waiting(app: &AppHandle) -> Vec<AccessAsk> {
    let state = app.state::<AppState>();
    let all: Vec<(u64, Ask)> = {
        let mut inner = lock(&state.plugins.asks.0);
        inner.purge(Instant::now(), &not_answered(app));
        inner.waiting.iter().map(|w| (w.number, w.ask.clone())).collect()
    };
    all.into_iter()
        .filter(|(number, ask)| match stops(app, ask) {
            None => true,
            Some(why) => {
                let mut inner = lock(&state.plugins.asks.0);
                if inner.take(*number).is_some() {
                    inner.became(&ask.key(), Became::Not(why.to_owned()));
                }
                false
            }
        })
        .map(|(number, ask)| AccessAsk {
            number,
            plugin_id: ask.id,
            plugin: ask.plugin,
            install: ask.install,
            client: ask.client,
            looking_for: ask.request.looking_for,
            why: ask.request.why,
            read: ask.request.read,
            write: ask.request.write,
        })
        .collect()
}

/// Puts `request` of a tool to the user: what the agent is told.
pub(super) async fn ask(app: &AppHandle, caller: Caller<'_>, request: AccessRequest) -> Result<String, String> {
    if let Some(why) = stopped(app, caller.id, caller.install, caller.generation, Some(caller.agent)) {
        return Err(why.into());
    }
    let request = mostik_plugin_host::checked_access(caller.manifest, caller.tool, request)?;
    let state = app.state::<AppState>();
    let ask = Ask {
        id: caller.id.to_owned(),
        install: caller.install,
        generation: caller.generation,
        agent: caller.agent.clone(),
        client: state.plugins.agents.client(caller.agent.number).unwrap_or_default(),
        plugin: caller.manifest.name.clone(),
        request,
    };
    let key = ask.key();
    let (mut new, mut again) = (false, false);
    let mut became = {
        let now = Instant::now();
        let mut inner = lock(&state.plugins.asks.0);
        inner.purge(now, &not_answered(app));
        let same = inner.remembered.iter().rev().find(|r| r.key == key);
        match same.map(|r| r.tell.subscribe()) {
            Some(became) => became,
            None => {
                if let Err(pause) = inner.may_ask(&ask.id, ask.agent.number, now) {
                    drop(inner);
                    audit_in(app, caller.generation, caller.id, "ask_access", None, "denied");
                    return Err(pause_text(app, pause));
                }
                new = true;
                again = inner.refusals.contains_key(&ask.id);
                let (tell, became) = watch::channel(Became::Waits);
                inner.remembered.push_back(Remembered {
                    key: key.clone(),
                    id: ask.id.clone(),
                    at: now,
                    tell,
                });
                inner.last += 1;
                let number = inner.last;
                inner.waiting.push_back(Waiting {
                    number,
                    ask: ask.clone(),
                    until: now + WAITS,
                });
                became
            }
        }
    };
    if new {
        changed(app);
        // The window is the app's, which may be hidden. After a refusal it is not brought up over what the
        // user does.
        if !again {
            let shown = app.clone();
            let _ = app.run_on_main_thread(move || crate::show_main(&shown));
        }
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(WAITS + Duration::from_secs(1)).await;
            changed(&app);
        });
    }
    let gave_up = async {
        while !caller.agent.cancelled.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let wait = CALL_WAITS.min(caller.until.saturating_duration_since(Instant::now()));
    tokio::select! {
        _ = tokio::time::timeout(wait, became.wait_for(|b| *b != Became::Waits)) => {}
        () = gave_up => {
            if new {
                withdraw(app, &key);
            }
        }
    }
    let what = became.borrow().clone();
    said(app, what)
}

/// The agent gave up on its request: nobody is asked about it any more.
fn withdraw(app: &AppHandle, key: &str) {
    let state = app.state::<AppState>();
    let any = {
        let mut inner = lock(&state.plugins.asks.0);
        let number = inner.waiting.iter().find(|w| w.ask.key() == key).map(|w| w.number);
        let any = number.is_some_and(|n| inner.take(n).is_some());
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
            "Пользователь недавно отказал в доступе, поэтому Мостик пока не спрашивает. Не просите другими словами: \
             спросите пользователя в разговоре."
                .into(),
            "The user recently refused access, so Mostik will not ask for now. Do not rephrase the request: ask the \
             user in the conversation."
                .into(),
        ),
        Pause::Full => t(
            app,
            "Другой запрос доступа уже ждёт ответа пользователя: дождитесь его, повторив вызов с теми же словами.".into(),
            "Another access request is already waiting for the user's answer. To wait for it, call again with the same \
             words."
                .into(),
        ),
        Pause::Often => t(
            app,
            "Слишком много запросов доступа. Повторите через несколько минут или попросите пользователя выбрать чаты в \
             «Настройки» > «Плагины»."
                .into(),
            "Too many requests for access. Try again in a few minutes, or ask the user to pick chats in Preferences > \
             Plugins."
                .into(),
        ),
    }
}

/// What the agent is told of what became of its request. The titles are other people's.
fn said(app: &AppHandle, became: Became) -> Result<String, String> {
    match became {
        Became::Waits => Ok(t(
            app,
            "Пользователь ещё НЕ решил: запрос ждёт его в окне Мостика (до 10 минут). Чтобы узнать, чем кончилось, \
             вызовите снова с теми же словами. Другими словами не просите."
                .into(),
            "The user has NOT decided yet: the request is waiting in Mostik's window (up to 10 minutes). To get the \
             result, call again with the same words. Do not rephrase."
                .into(),
        )),
        Became::Given(chats) => {
            let list = chats.join("\n");
            Ok(super::agents::wrapped(&t(
                app,
                format!("Пользователь дал доступ (весь список: list_sources):\n{list}"),
                format!("The user granted access (full list: list_sources):\n{list}"),
            )))
        }
        Became::Refused => Err(t(
            app,
            "Пользователь отказал в доступе. Не просите другими словами: спросите, что делать.".into(),
            "The user refused access. Do not rephrase the request: ask them what to do.".into(),
        )),
        Became::Not(why) => Err(t(
            app,
            format!("Доступ не дан: {why}"),
            format!("Access not granted: {why}"),
        )),
    }
}

/// The rights request `number` is for, when it waits and is of plugin `id` under approval `install`: what
/// may be given by it.
pub(super) fn rights_of(state: &AppState, number: u64, id: &str, install: u64) -> Option<Vec<ChatRight>> {
    let inner = lock(&state.plugins.asks.0);
    let w = inner.waiting.iter().find(|w| w.number == number)?;
    let r = &w.ask.request;
    w.ask.is_of(id, install).then(|| {
        let read = r.read.then_some(ChatRight::Read);
        // Writing only with each message shown to the user: an agent asks for no more.
        read.into_iter().chain(r.write.then_some(ChatRight::Ask)).collect()
    })
}

/// Who asks, for the window that gives it.
pub(super) fn client_of(state: &AppState, number: u64) -> Option<String> {
    let inner = lock(&state.plugins.asks.0);
    let w = inner.waiting.iter().find(|w| w.number == number)?;
    Some(w.ask.client.clone())
}

/// A request taken to be given: it waits no more, whatever its agent does.
pub(super) struct Reserved(Ask);

/// Takes request `number` of plugin `id` under approval `install`, when it waits and may still be given, under
/// the lock of the plugins.
pub(super) fn reserve(
    state: &AppState,
    plugins: &super::Inner,
    number: u64,
    id: &str,
    install: u64,
) -> Option<Reserved> {
    let mut inner = lock(&state.plugins.asks.0);
    let w = inner.waiting.iter().find(|w| w.number == number)?;
    let a = &w.ask;
    let goes = a.is_of(id, install)
        && Instant::now() < w.until
        && super::stopped_by(state, plugins, id, install, a.generation, Some(&a.agent)).is_none();
    if !goes {
        return None;
    }
    inner.take(number).map(Reserved)
}

/// Nothing was given by the request after all.
pub(super) fn failed(state: &AppState, Reserved(ask): Reserved, why: &str) {
    lock(&state.plugins.asks.0).became(&ask.key(), Became::Not(why.to_owned()));
}

/// A chat given by a request: the rights, each with how long it is for, in words.
pub(super) struct GivenChat {
    pub(super) chat: String,
    pub(super) title: String,
    pub(super) rights: Vec<(ChatRight, String)>,
}

/// What is given by the request.
pub(super) fn given(app: &AppHandle, state: &AppState, Reserved(ask): Reserved, key: &str, chats: &[GivenChat]) {
    let mut inner = lock(&state.plugins.asks.0);
    inner.refusals.remove(&ask.id);
    let mut lines: Vec<String> = chats
        .iter()
        .take(MOST_TOLD)
        .map(|c| {
            let rights: Vec<String> = c
                .rights
                .iter()
                .map(|(r, term)| {
                    let right = match r.writes() {
                        false => t(app, "читать".into(), "read".into()),
                        true => t(
                            app,
                            "писать с подтверждением".into(),
                            "write, with each message confirmed by the user".into(),
                        ),
                    };
                    format!("{right} ({term})")
                })
                .collect();
            let title = short(&c.title, 64);
            format!("{} «{title}»: {}", seen_as(key, &c.chat), rights.join(", "))
        })
        .collect();
    if chats.len() > MOST_TOLD {
        let more = chats.len() - MOST_TOLD;
        lines.push(t(app, format!("и ещё {more}"), format!("and {more} more")));
    }
    inner.became(&ask.key(), Became::Given(lines));
}

/// The user refuses a request.
#[tauri::command]
pub async fn refuse_access(app: AppHandle, args: Args<cmd::RefuseAccess>) -> Result<Out<cmd::RefuseAccess>, String> {
    let NumberArgs { number } = args;
    let state = app.state::<AppState>();
    let ask = {
        let now = Instant::now();
        let mut inner = lock(&state.plugins.asks.0);
        inner.purge(now, &not_answered(&app));
        let ask = inner.take(number);
        if let Some(ask) = &ask {
            inner.refused(&ask.id, now);
            inner.became(&ask.key(), Became::Refused);
        }
        ask
    };
    if let Some(ask) = ask {
        audit_in(&app, ask.generation, &ask.id, "ask_access", None, "cancelled");
    }
    Ok(changed(&app))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn request(looking_for: &str) -> AccessRequest {
        AccessRequest {
            looking_for: looking_for.into(),
            why: "to look".into(),
            read: true,
            write: false,
        }
    }

    fn ask(id: &str, number: u64, looking_for: &str) -> Ask {
        Ask {
            id: id.into(),
            install: 1,
            generation: 1,
            agent: ForAgent {
                number,
                cancelled: Arc::default(),
                tool: "request_access".into(),
                epoch: 0,
                told: vec![],
                read: std::collections::BTreeSet::new(),
            },
            client: "agent".into(),
            plugin: "P".into(),
            request: request(looking_for),
        }
    }

    fn put(inner: &mut Inner, ask: Ask, now: Instant) -> watch::Receiver<Became> {
        let (tell, became) = watch::channel(Became::Waits);
        inner.remembered.push_back(Remembered {
            key: ask.key(),
            id: ask.id.clone(),
            at: now,
            tell,
        });
        inner.last += 1;
        let number = inner.last;
        inner.waiting.push_back(Waiting {
            number,
            ask,
            until: now + WAITS,
        });
        became
    }

    #[test]
    fn the_same_request_of_the_same_agent_is_one() {
        assert_eq!(ask("p", 1, "a").key(), ask("p", 1, "a").key());
        for other in [ask("p", 1, "b"), ask("p", 2, "a"), ask("q", 1, "a")] {
            assert_ne!(ask("p", 1, "a").key(), other.key());
        }
        let mut more = ask("p", 1, "a");
        more.request.write = true;
        assert_ne!(ask("p", 1, "a").key(), more.key());
    }

    #[test]
    fn the_user_is_asked_by_one_at_a_time_and_seldom() {
        let mut inner = Inner::default();
        let now = Instant::now();
        assert_eq!(inner.may_ask("p", 1, now), Ok(()));
        put(&mut inner, ask("p", 1, "a"), now);
        // Neither the plugin nor the agent has another meanwhile.
        assert_eq!(inner.may_ask("p", 2, now), Err(Pause::Full));
        assert_eq!(inner.may_ask("q", 1, now), Err(Pause::Full));
        assert_eq!(inner.may_ask("q", 2, now), Ok(()));
        assert!(inner.take(1).is_some() && inner.take(1).is_none());
        assert_eq!(inner.may_ask("p", 1, now), Ok(()));
        assert_eq!(inner.may_ask("p", 1, now), Ok(()));
        assert_eq!(inner.may_ask("p", 1, now), Err(Pause::Often));
        assert_eq!(inner.may_ask("r", 3, now), Ok(()));
        assert_eq!(inner.may_ask("r", 3, now), Err(Pause::Often));
        let later = now + ASKS_TIME + Duration::from_secs(1);
        assert_eq!(inner.may_ask("p", 1, later), Ok(()));
    }

    #[test]
    fn after_a_refusal_it_is_quiet_for_longer_each_time() {
        let mut inner = Inner::default();
        let now = Instant::now();
        inner.refused("p", now);
        assert_eq!(inner.may_ask("p", 1, now + PAUSE / 2), Err(Pause::Refused));
        assert_eq!(inner.may_ask("q", 1, now), Ok(()));
        let then = now + PAUSE;
        assert_eq!(inner.may_ask("p", 1, then), Ok(()));
        inner.refused("p", then);
        assert_eq!(inner.may_ask("p", 1, then + PAUSE), Err(Pause::Refused));
        assert_eq!(inner.may_ask("p", 1, then + PAUSE * 2), Ok(()));
        for _ in 0..20 {
            inner.refused("p", then);
        }
        assert!(inner.refusals["p"].until <= then + LONGEST_PAUSE);
        // It is forgotten long after.
        inner.purge(then + LONGEST_PAUSE * 3, "late");
        assert!(inner.refusals.is_empty());
    }

    #[test]
    fn what_was_answered_is_asked_anew_once_the_user_says_otherwise() {
        let asks = Asks::default();
        let now = Instant::now();
        let left = || -> Vec<String> { lock(&asks.0).remembered.iter().map(|r| r.id.clone()).collect() };
        for (id, what) in [
            ("p", Became::Refused),
            ("p", Became::Given(vec![])),
            ("q", Became::Refused),
        ] {
            let mut inner = lock(&asks.0);
            let ask = ask(id, 1, &format!("{what:?}"));
            put(&mut inner, ask.clone(), now);
            inner.became(&ask.key(), what);
        }
        lock(&asks.0).refused("p", now);
        asks.may_ask("p");
        assert_eq!(left(), ["p", "q"]);
        assert!(asks.refused_until().is_empty());
        asks.revoked("q");
        asks.revoked("p");
        assert_eq!(left(), ["q"]);
    }

    #[test]
    fn a_request_goes_with_its_agent_its_session_and_its_time() {
        let asks = Asks::default();
        let now = Instant::now();
        let became = put(&mut lock(&asks.0), ask("p", 5, "a"), now);
        assert!(!asks.agent_gone(4) && asks.agent_gone(5));
        assert!(matches!(*became.borrow(), Became::Not(_)));
        let became = put(&mut lock(&asks.0), ask("p", 6, "a"), now);
        lock(&asks.0).purge(now + WAITS, "late");
        assert_eq!(*became.borrow(), Became::Not("late".into()));
        let became = put(&mut lock(&asks.0), ask("p", 7, "a"), now);
        asks.end();
        assert!(matches!(*became.borrow(), Became::Not(_)));
        let inner = lock(&asks.0);
        assert!(inner.waiting.is_empty() && inner.remembered.is_empty());
    }
}
