//! AI agents asked by plugins ([`Permission::Agents`], [`Effect::Ask`]) through the runner: a program of the
//! user's (`mostik-agents`) that runs the agents, so that Mostik itself starts none.
//!
//! The runner connects to the socket the bridges of agents use (see [`super::agents`]) and says it is a runner
//! in its first line (see [`mostik_plugin_api::runner`]). The user lets it in in a window of the system, once for
//! its program; one runner at a time. Then each question of a plugin is a turn: Mostik puts the answer, empty, in
//! the conversation of the plugin's chat (see [`super::chat::conversations`]), asks the runner, and passes the
//! pieces on to the page as they come, every [`FLUSH`]; only the answer ended is written. At most [`MAX_GOING`]
//! answers come at once, the others wait. The user stops one with "Stop": the runner stops its agent, which keeps
//! what it wrote. An answer for a chat's field (`draft`, of a command) comes into a card above it too. Nothing
//! comes back to the plugin.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use mostik_core::{ChatId, Timestamp};
use mostik_ipc::cmd::{self, Args, Out, RunnerArgs, TurnArgs};
use mostik_ipc::plugins::{AnswerState, PluginEvent, RunnerAgent, RunnerInfo};
use mostik_plugin_api::runner::{self, AgentInfo, FromRunner, ToRunner};
use mostik_plugin_api::{Permission, limits};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use super::chat::conversations;
use super::icon::Drawn;
use super::peer::Program;
use super::window::{self, Part};
use super::{
    AppState, PLUGINS_EVENT, audit_in, changed, dir, lang, lock, place, read_bounded, sha256_hex, t, write_atomic,
};

/// The most answers coming at once: each is a process of the agent's (Claude's takes some 230 MB).
const MAX_GOING: usize = 3;
/// How many times a minute a runner may tell of other agents: more are not taken.
const AGENTS_PER_MINUTE: usize = 6;
/// How long a runner has to end an answer the user stopped: then it ends without it.
const STOP_GRACE: Duration = Duration::from_secs(15);
/// The most programs refused as runners that are remembered until Mostik exits.
const MAX_REFUSED: usize = 32;
/// The most turns waiting for their place.
const MAX_WAITING: usize = 12;
/// How often the pieces of answers are passed on to the page.
const FLUSH: Duration = Duration::from_millis(50);
/// How long a runner may take to read a line sent to it: one that does not is gone, whatever its connection says.
const WRITE_WAIT: Duration = Duration::from_secs(30);
/// The programs let in as runners once for all, in the plugins' directory.
const RUNNERS: &str = "runners.json";
const MAX_RUNNERS_FILE: usize = 64 * 1024;
/// The agents of the runner connected last (see [`known`]).
const KNOWN: &str = "runner-agents.json";
const MAX_KNOWN_FILE: usize = 128 * 1024;
/// How many programs are remembered.
const MAX_REMEMBERED: usize = 8;
/// The agent of a conversation when no runner tells of one.
const DEFAULT_AGENT: &str = "claude";
/// The most pictures of agents kept, of those runners told of since Mostik started.
const MAX_FACES: usize = 2 * runner::MAX_AGENTS;

/// The runner, and the turns of agents.
#[derive(Default)]
pub struct Talk(StdMutex<Inner>);

#[derive(Default)]
struct Inner {
    /// The last number given to a turn or a runner.
    last: u64,
    runner: Option<Runner>,
    /// A runner is asked about now.
    asking: bool,
    /// The programs let in once for all, the last first: read with the plugins (see [`read_let_in`]).
    let_in: Vec<Program>,
    /// Programs the user did not let in, while Mostik runs, by their [`Program::id`].
    refused: BTreeSet<String>,
    turns: BTreeMap<u64, Turn>,
    /// The turns waiting for their place, the first first.
    waiting: VecDeque<u64>,
    /// Conversations (plugin, key) with a turn being put or written: no other turn begins in them meanwhile. Once
    /// for each, released once.
    held: Vec<(String, String)>,
    /// The same of a refused question being marked as missed: no turn begins, but nothing to keep open either.
    marking: Vec<(String, String)>,
    /// Of those held, the conversations closed meanwhile (by the user, or a thread with its answer trimmed off):
    /// the turn being put is not asked. With the number its chat gave next as it went, when it went with a write:
    /// a turn begun after that has the conversation made again, and is asked.
    cancelled: Vec<(String, String, Option<u64>)>,
    /// The pieces are being passed on.
    flushing: bool,
    /// The pictures of agents (by ID) drawn anew: kept while Mostik runs, so that a conversation has its agent's
    /// while no runner is connected too.
    faces: BTreeMap<String, Drawn>,
    /// The agents of the runner connected last, without pictures; None till read from [`KNOWN`]. With the number
    /// of the list, one more for each other, and that of the one on disk.
    known: Option<Vec<AgentInfo>>,
    known_number: u64,
    known_saved: u64,
}

struct Runner {
    number: u64,
    client: String,
    program: Option<Program>,
    agents: Vec<AgentInfo>,
    /// When it told of other agents in the last minute: each time their pictures are drawn again.
    told: std::collections::VecDeque<Instant>,
    /// What it told last past those: taken in once the minute allows, as nothing else may come.
    later: Option<Vec<AgentInfo>>,
    /// That is waited for: one wait at a time.
    waits: bool,
    out: mpsc::Sender<Vec<u8>>,
    /// Ends its connection: it was forgotten, or no plugin asks any more.
    end: Arc<tokio::sync::Notify>,
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.end.notify_one();
    }
}

struct Turn {
    plugin: String,
    install: u64,
    generation: u64,
    /// The plugin's name.
    name: String,
    conversation: String,
    title: String,
    /// The answer's number in the chat.
    n: u64,
    ask: runner::Ask,
    agent_title: String,
    /// The runner it went to.
    sent: Option<u64>,
    text: String,
    chars: usize,
    /// What came last and is not cleaned yet: an emoji, a joiner or a mark may go on in the next piece.
    tail: String,
    /// What of it the page has, in bytes and characters.
    passed: usize,
    passed_chars: usize,
    /// For the field of this chat and thread.
    draft: Option<(ChatId, Option<Timestamp>)>,
    stopping: bool,
    /// It came to [`runner::MAX_ANSWER`]: the rest is left out.
    full: bool,
}

impl Turn {
    /// Adds what of the tail is whole to the text, cleaned: up to its last space, or all of it at the end
    /// (`all`) or when it grows long. Nothing hidden: what the agent writes may be what a chat it read told it
    /// to write. Whether the answer came to [`runner::MAX_ANSWER`] now.
    fn settle(&mut self, all: bool) -> bool {
        if self.full {
            self.tail.clear();
            return false;
        }
        let whole = match all || self.tail.len() > 1024 {
            true => self.tail.len(),
            false => match self.tail.rfind(|c: char| c.is_ascii_whitespace()) {
                Some(at) => at,
                None => return false,
            },
        };
        let rest = self.tail.split_off(whole);
        let clean = mostik_plugin_api::cleaned(&self.tail, true, runner::MAX_ANSWER);
        self.tail = rest;
        let room = runner::MAX_ANSWER.saturating_sub(self.chars);
        let piece: &str = match clean.char_indices().nth(room) {
            Some((at, _)) => &clean[..at],
            None => &clean,
        };
        self.text.push_str(piece);
        self.chars += piece.chars().count();
        if self.chars >= runner::MAX_ANSWER {
            self.full = true;
            self.tail.clear();
            return true;
        }
        false
    }
}

impl Inner {
    /// Takes the agents of the runner connected now as those known, under the lock they were taken in with: a
    /// runner gone right after does not take them along. [`keep_known`] saves them after.
    fn know(&mut self) {
        let Some(r) = self.runner.as_ref() else {
            return;
        };
        let kept: Vec<AgentInfo> = r
            .agents
            .iter()
            .map(|a| AgentInfo {
                icon: None,
                ..a.clone()
            })
            .collect();
        if self.known.as_ref() != Some(&kept) {
            self.known = Some(kept);
            self.known_number += 1;
        }
    }

    fn going(&self) -> usize {
        self.turns.values().filter(|t| t.sent.is_some()).count()
    }

    fn of(&self, plugin: &str, key: &str) -> Option<u64> {
        self.turns
            .iter()
            .find(|(_, t)| t.plugin == plugin && t.conversation == key)
            .map(|(id, _)| *id)
    }

    /// Whether conversation `key` of `plugin` has a turn: coming, waiting, being put or written.
    fn busy(&self, plugin: &str, key: &str) -> bool {
        let here = |(p, k): &(String, String)| p == plugin && k == key;
        self.of(plugin, key).is_some() || self.held.iter().any(here) || self.marking.iter().any(here)
    }

    fn release(&mut self, plugin: &str, key: &str) {
        if let Some(at) = self.held.iter().position(|(p, k)| p == plugin && k == key) {
            self.held.remove(at);
        }
        self.cancelled.retain(|(p, k, _)| p != plugin || k != key);
    }

    fn agent(&self, id: &str) -> Option<&AgentInfo> {
        self.runner.as_ref()?.agents.iter().find(|a| a.id == id)
    }

    /// Draws the pictures of the runner's agents, only one not drawn before. Of agents the runner no longer has,
    /// at most [`MAX_FACES`] in all are kept.
    fn draw_faces(&mut self) {
        let Some(runner) = &self.runner else {
            return;
        };
        for a in &runner.agents {
            self.faces.entry(a.id.clone()).or_default().draw(a.icon.as_deref());
        }
        if self.faces.len() > MAX_FACES {
            self.faces.retain(|id, _| runner.agents.iter().any(|a| &a.id == id));
        }
    }
}

/// What the page shows of a plugin's chat beside what is written: the answers coming, as far as they came, the
/// conversations they are of, and the runner's agents.
#[derive(Default)]
pub(super) struct Now {
    pub(super) answers: BTreeMap<u64, (String, AnswerState)>,
    pub(super) going: BTreeSet<String>,
    agents: Vec<AgentInfo>,
    /// While no runner is connected, the agents of the one connected last: for titles and models only, not for
    /// what the next one can do.
    known: Vec<AgentInfo>,
    /// The pictures of agents drawn, and whether each is only a shape.
    faces: BTreeMap<String, (String, bool)>,
    /// The plugin asks agents.
    pub(super) asks: bool,
}

impl Now {
    pub(super) fn forks(&self, agent: &str) -> bool {
        self.agents.iter().find(|a| a.id == agent).is_none_or(|a| a.fork)
    }

    /// Of the runner's agents, else of those known.
    fn told(&self, agent: &str) -> Option<&AgentInfo> {
        self.agents.iter().chain(&self.known).find(|a| a.id == agent)
    }

    pub(super) fn title(&self, agent: &str) -> String {
        match self.told(agent) {
            Some(a) => a.title.clone(),
            None if agent == DEFAULT_AGENT => "Claude".into(),
            // As [`cleaned_agents`] names one: an ID of its answers is not taken for Mostik's.
            None if mostik_plugin_api::reserved_name(agent) => "agent".into(),
            None => agent.to_owned(),
        }
    }

    /// The picture of `agent`, drawn, and whether it is only a shape.
    pub(super) fn face(&self, agent: &str) -> Option<(String, bool)> {
        self.faces.get(agent).cloned()
    }

    pub(super) fn models(&self, agent: &str) -> Vec<String> {
        self.told(agent).map(|a| a.models.clone()).unwrap_or_default()
    }
}

pub(super) fn now(app: &AppHandle, id: &str) -> Now {
    let state = app.state::<AppState>();
    let known = known(app);
    let (asks, install) = {
        let plugins = lock(&state.plugins.inner);
        let e = plugins.entry(id);
        let asks = e.is_some_and(|e| e.record.permissions.contains(&Permission::Agents));
        (asks, e.map(|e| e.record.install))
    };
    let inner = lock(&state.plugins.talk.0);
    // Those of its approval now: one asked before it was turned off and on again is not its answer.
    let mine = || {
        inner
            .turns
            .values()
            .filter(|t| t.plugin == id && Some(t.install) == install)
    };
    Now {
        answers: mine()
            .map(|t| {
                let state = if t.sent.is_some() {
                    AnswerState::Going
                } else {
                    AnswerState::Waiting
                };
                (t.n, (t.text.clone(), state))
            })
            .collect(),
        // Not one held only: nothing can be stopped there yet. What the user sends there meanwhile is refused,
        // and comes back in the field.
        going: mine().map(|t| t.conversation.clone()).collect(),
        agents: inner.runner.as_ref().map(|r| r.agents.clone()).unwrap_or_default(),
        // Without a runner, those it had: a conversation's model is picked from them meanwhile.
        known: match inner.runner {
            Some(_) => vec![],
            None => known,
        },
        faces: inner
            .faces
            .iter()
            .filter_map(|(id, d)| Some((id.clone(), (d.shown()?, d.plain()))))
            .collect(),
        asks,
    }
}

/// Of `agents`, the one a new conversation has: the first that is ready.
fn first_of(agents: &[AgentInfo]) -> Option<&AgentInfo> {
    agents.iter().find(|a| a.ready).or(agents.first())
}

/// The agent a new conversation has: the runner's first that is ready.
pub(super) fn first_agent(app: &AppHandle) -> String {
    let state = app.state::<AppState>();
    // Without a runner, that of the one connected last: the one whose profile and model the plugin's page picks.
    let known = known(app);
    let inner = lock(&state.plugins.talk.0);
    let agents = inner.runner.as_ref().map_or(known.as_slice(), |r| r.agents.as_slice());
    first_of(agents).map_or(DEFAULT_AGENT.into(), |a| a.id.clone())
}

/// Whether an answer comes, or waits, in conversation `key` of plugin `id`.
pub(super) fn busy(app: &AppHandle, id: &str, key: &str) -> bool {
    lock(&app.state::<AppState>().plugins.talk.0).busy(id, key)
}

/// The conversations of plugin `id` with an answer coming or waiting.
pub(super) fn busy_keys(app: &AppHandle, id: &str) -> Vec<String> {
    let state = app.state::<AppState>();
    let inner = lock(&state.plugins.talk.0);
    let held = inner.held.iter().filter(|(p, _)| p == id).map(|(_, k)| k.clone());
    inner
        .turns
        .values()
        .filter(|t| t.plugin == id)
        .map(|t| t.conversation.clone())
        .chain(held)
        .collect()
}

/// Conversation `key` of plugin `id` may have a turn again.
fn release(app: &AppHandle, id: &str, key: &str) {
    lock(&app.state::<AppState>().plugins.talk.0).release(id, key);
}

/// What plugin `id` asks with [`Effect::Ask`](mostik_plugin_api::Effect::Ask), from a run under approval
/// `install` in session `generation`: a turn of the agent of the conversation, for the field of `draft` too.
pub(super) struct Question {
    pub(super) conversation: String,
    pub(super) title: Option<String>,
    pub(super) prompt: String,
    /// In place of `prompt` when the agent has nothing of the conversation yet.
    pub(super) whole: Option<String>,
    pub(super) shown: Option<String>,
    pub(super) system: Option<String>,
    pub(super) draft: Option<(ChatId, Option<Timestamp>)>,
    /// Of a message the user wrote in the plugin's chat.
    pub(super) own: bool,
}

/// Begins the turn of question `q` of plugin `id` (its name `name`): why it cannot, for the user.
pub(super) fn ask(
    app: &AppHandle,
    (id, install, generation): (&str, u64, u64),
    name: &str,
    mut q: Question,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let lang = lang(app);
    let taken = {
        let mut inner = lock(&state.plugins.talk.0);
        let mark = (id.to_owned(), q.conversation.clone());
        let taken = if let Some(r) = &inner.runner {
            if inner.busy(id, &q.conversation) {
                Err(Some(t(
                    app,
                    "Агент ещё отвечает: дождитесь или остановите".into(),
                    "The agent is still answering: wait or stop it".into(),
                )))
            } else if inner.waiting.len() >= MAX_WAITING {
                Err(Some(t(
                    app,
                    "Слишком много вопросов сразу".into(),
                    "Too many questions at once".into(),
                )))
            } else {
                let agent = first_of(&r.agents).map_or(DEFAULT_AGENT.to_owned(), |a| a.id.clone());
                Ok((agent, inner.going() >= MAX_GOING))
            }
        } else {
            // Said after the lock: it looks at the program's file.
            Err(None)
        };
        // Held also while a refusal is marked: the next turn knows of it.
        match taken.is_ok() {
            true => inner.held.push(mark),
            false => inner.marking.push(mark),
        }
        taken
    };
    let (agent, waiting) = match taken {
        Ok(taken) => taken,
        Err(why) => {
            // What the plugin sends next misses this question: the conversation remembers it, before another turn
            // may begin in it.
            conversations::missed(app, (id, install, generation), &q.conversation);
            {
                let mut inner = lock(&state.plugins.talk.0);
                if let Some(at) = inner.marking.iter().position(|(p, k)| p == id && k == &q.conversation) {
                    inner.marking.remove(at);
                }
            }
            // Only then: it looks at the program's file, which may take long.
            return Err(why.unwrap_or_else(|| not_running(app)));
        }
    };
    let begun = conversations::begin(app, (id, install, generation), &mut q, &agent, waiting);
    let begun = match begun {
        Ok(begun) => begun,
        Err(why) => {
            // Before another turn may begin: it must know.
            conversations::missed(app, (id, install, generation), &q.conversation);
            release(app, id, &q.conversation);
            return Err(why);
        }
    };
    let mut inner = lock(&state.plugins.talk.0);
    let ready = inner
        .agent(&begun.agent)
        .map(|a| (a.ready, a.title.clone(), a.why.clone(), a.profile));
    let (ready, agent_title, why, profiles) = ready.unwrap_or((false, begun.agent.clone(), None, false));
    inner.last += 1;
    let turn_id = inner.last;
    // A conversation the agent has nothing of (new, or made again after it was closed), or one it missed a
    // question of: what the plugin sends since then misses it too.
    let fresh = (begun.session.is_none() && begun.fork.is_none()) || begun.missed;
    let prompt = match (fresh, q.whole) {
        (true, Some(whole)) => whole,
        _ => q.prompt,
    };
    let ask = runner::Ask {
        id: turn_id,
        agent: begun.agent.clone(),
        model: begun.model,
        profile: begun.profile,
        fork: if begun.session.is_none() { begun.fork } else { None },
        session: begun.session,
        system: q.system.filter(|s| !s.trim().is_empty()),
        prompt,
        lang,
    };
    // Closed while it was put; not before it was made again for it.
    let closed = inner
        .cancelled
        .iter()
        .any(|(p, k, upto)| p == id && k == &q.conversation && upto.is_none_or(|u| begun.n < u));
    let refused = if closed {
        Some(t(app, "Разговор закрыт".into(), "The conversation is closed".into()))
    } else if !ready {
        // The runner's words, said as its own: Mostik's line would carry them otherwise.
        Some(match why {
            Some(why) => runner_says(app, &why),
            None => t(
                app,
                format!("У исполнителя нет агента {agent_title}"),
                format!("The runner has no agent {agent_title}"),
            ),
        })
    } else if ask.profile.is_some() && !profiles {
        Some(no_profiles(app))
    } else if ask.problem().is_some() || runner::bounded_line(&ToRunner::Ask(ask.clone())).is_none() {
        Some(t(
            app,
            "Вопрос слишком длинный".into(),
            "The question is too long".into(),
        ))
    } else {
        None
    };
    if let Some(why) = refused {
        drop(inner);
        // Closed while it was put, and made again for it by a command: it goes again.
        if closed && begun.made {
            conversations::unmake(app, (id, install, generation), &q.conversation);
        }
        let _ = conversations::finish(
            app,
            (id, install, generation),
            &q.conversation,
            begun.n,
            String::new(),
            AnswerState::Lost,
            None,
            None,
            true,
        );
        release(app, id, &q.conversation);
        return Err(why);
    }
    inner.turns.insert(
        turn_id,
        Turn {
            plugin: id.to_owned(),
            install,
            generation,
            name: name.to_owned(),
            conversation: q.conversation.clone(),
            title: begun.title,
            n: begun.n,
            ask,
            agent_title,
            sent: None,
            text: String::new(),
            chars: 0,
            tail: String::new(),
            passed: 0,
            passed_chars: 0,
            draft: q.draft,
            stopping: false,
            full: false,
        },
    );
    inner.waiting.push_back(turn_id);
    inner.release(id, &q.conversation);
    // A card above the field at once, also of one that waits: it may be stopped before it goes.
    let card = inner
        .turns
        .get(&turn_id)
        .and_then(|t| answer_event(t, AnswerState::Waiting, None));
    drop(inner);
    // The page may have read the chat before the turn was there: now it may be stopped, not sent to.
    conversations::chat_changed(app, id);
    if let Some(e) = card {
        let _ = app.emit(PLUGINS_EVENT, e);
    }
    audit_in(app, generation, id, "ask", None, "ok");
    next(app);
    Ok(())
}

/// Sends the turns waiting while there are places: a turn sent is coming.
/// Why a turn of a profile is not sent: the runner, older than profiles, would answer with its own sign-in.
fn no_profiles(app: &AppHandle) -> String {
    t(
        app,
        "Исполнитель не знает профилей: обновите его".into(),
        "The runner knows no profiles: update it".into(),
    )
}

fn next(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mut events = vec![];
    let mut lost = vec![];
    let mut unprofiled = vec![];
    let mut sent = vec![];
    // The approvals and session the turns were asked under, which must last: a plugin turned off, removed or
    // approved anew, or a session that ended, sends nothing more.
    let alive = |plugin: &str, install: u64, generation: u64| {
        state.session.is_current(generation) && lock(&state.plugins.inner).current(plugin, install).is_some()
    };
    let mut obsolete = vec![];
    {
        let mut inner = lock(&state.plugins.talk.0);
        while inner.going() < MAX_GOING {
            let Some(id) = inner.waiting.pop_front() else { break };
            let Some((number, out)) = inner.runner.as_ref().map(|r| (r.number, r.out.clone())) else {
                lost.push(id);
                continue;
            };
            let Some(turn) = inner.turns.get(&id) else { continue };
            // Stopped meanwhile: it ends as such, by whoever stopped it.
            if turn.stopping {
                continue;
            }
            if !alive(&turn.plugin, turn.install, turn.generation) {
                obsolete.push(id);
                continue;
            }
            // Of the runner it goes to now: another may have come since it was asked.
            if turn.ask.profile.is_some() && !inner.agent(&turn.ask.agent).is_some_and(|a| a.profile) {
                unprofiled.push(id);
                continue;
            }
            let line = runner::line(&ToRunner::Ask(turn.ask.clone()));
            if out.try_send(line).is_err() {
                lost.push(id);
                continue;
            }
            let Some(turn) = inner.turns.get_mut(&id) else { continue };
            turn.sent = Some(number);
            sent.push((turn.plugin.clone(), turn.install, turn.generation, turn.n));
            if let Some(e) = answer_event(turn, AnswerState::Going, None) {
                events.push(e);
            }
        }
        if !inner.turns.is_empty() && !inner.flushing {
            inner.flushing = true;
            let app = app.clone();
            tauri::async_runtime::spawn(async move { flush(&app).await });
        }
    }
    // Written outside the lock: the files' lock comes after it nowhere.
    for (plugin, install, generation, n) in sent {
        conversations::going(app, (&plugin, install, generation), n);
    }
    for e in events {
        let _ = app.emit(PLUGINS_EVENT, e);
    }
    if !lost.is_empty() {
        let why = not_running(app);
        for id in lost {
            end(app, id, End::Lost(why.clone()));
        }
    }
    for id in unprofiled {
        end(app, id, End::Lost(no_profiles(app)));
    }
    let gone = t(
        app,
        "Плагин выключили или изменили: вопрос не отправлен".into(),
        "The plugin was turned off or changed: the question was not sent".into(),
    );
    for id in obsolete {
        end(app, id, End::Lost(gone.clone()));
    }
}

/// The card above the field of a turn's chat, as it is now.
fn answer_event(turn: &Turn, state: AnswerState, why: Option<String>) -> Option<PluginEvent> {
    let (chat_id, thread) = turn.draft.clone()?;
    Some(PluginEvent::Answer {
        plugin_id: turn.plugin.clone(),
        install: turn.install,
        plugin: turn.name.clone(),
        agent: turn.agent_title.clone(),
        chat_id,
        thread,
        turn: turn.ask.id,
        text: turn.text.clone(),
        state,
        why,
    })
}

/// Passes on what came of the answers, every [`FLUSH`], while they come.
async fn flush(app: &AppHandle) {
    let state = app.state::<AppState>();
    loop {
        tokio::time::sleep(FLUSH).await;
        let mut events = vec![];
        {
            let mut inner = lock(&state.plugins.talk.0);
            if inner.turns.is_empty() {
                inner.flushing = false;
                return;
            }
            for turn in inner.turns.values_mut() {
                if turn.passed == turn.text.len() {
                    continue;
                }
                events.push(PluginEvent::Stream {
                    plugin_id: turn.plugin.clone(),
                    conversation: turn.conversation.clone(),
                    n: turn.n,
                    from: u32::try_from(turn.passed_chars).unwrap_or(u32::MAX),
                    text: turn.text[turn.passed..].to_owned(),
                });
                if let Some(e) = answer_event(turn, AnswerState::Going, None) {
                    events.push(e);
                }
                turn.passed = turn.text.len();
                turn.passed_chars = turn.chars;
            }
        }
        for e in events {
            let _ = app.emit(PLUGINS_EVENT, e);
        }
    }
}

/// How a turn ended.
enum End {
    Done {
        session: Option<String>,
        at: Option<String>,
        stopped: bool,
        text: Option<String>,
    },
    Failed {
        why: String,
        session: Option<String>,
    },
    /// The runner went, or never came.
    Lost(String),
}

/// Ends turn `id`: its answer is written, the card above a field told, the next turn sent.
fn end(app: &AppHandle, id: u64, how: End) {
    let state = app.state::<AppState>();
    let turn = {
        let mut inner = lock(&state.plugins.talk.0);
        inner.waiting.retain(|w| *w != id);
        let turn = inner.turns.remove(&id);
        // Held until it is written: the next turn of the conversation knows whether the agent got this one.
        if let Some(t) = &turn {
            inner.held.push((t.plugin.clone(), t.conversation.clone()));
        }
        turn
    };
    let Some(mut turn) = turn else { return };
    turn.settle(true);
    // Of a plugin turned off, removed or changed since it asked, or of a session that ended, nothing is
    // written or shown: the answer is not for the plugin that is there now.
    let ours = state.session.is_current(turn.generation)
        && lock(&state.plugins.inner).current(&turn.plugin, turn.install).is_some();
    if !ours {
        release(app, &turn.plugin, &turn.conversation);
        // A page open on its chat may still show it coming.
        conversations::chat_changed(app, &turn.plugin);
        next(app);
        return;
    }
    let (text, state_now, at, session, why) = match how {
        End::Done {
            session,
            at,
            stopped,
            text,
        } => {
            let whole = text.filter(|t| !t.trim().is_empty() && !turn.full);
            let text = runner::answer_cut(&whole.unwrap_or(turn.text.clone())).to_owned();
            let state = if stopped || turn.stopping {
                AnswerState::Stopped
            } else {
                AnswerState::Done
            };
            let why = turn.full.then(|| {
                t(
                    app,
                    "Ответ обрезан: он слишком длинный".into(),
                    "The answer is cut: it is too long".into(),
                )
            });
            (text, state, at, session, why)
        }
        End::Failed { why, session } => (turn.text.clone(), AnswerState::Lost, None, session, Some(why)),
        End::Lost(why) => (turn.text.clone(), AnswerState::Lost, None, None, Some(why)),
    };
    // The agent tells its session as it starts.
    let began = session.is_some();
    let written = conversations::finish(
        app,
        (&turn.plugin, turn.install, turn.generation),
        &turn.conversation,
        turn.n,
        text.clone(),
        state_now,
        at,
        session,
        // Lost, or stopped before the agent began: before it went to the runner, or before it started the agent.
        state_now == AnswerState::Lost || turn.sent.is_none() || (state_now == AnswerState::Stopped && !began),
    );
    if let Some(why) = &why {
        let of = (turn.plugin.as_str(), turn.install, turn.generation);
        conversations::say(app, of, Some(&turn.conversation), why);
    }
    release(app, &turn.plugin, &turn.conversation);
    if written.is_err() {
        // Not written, and so not told: the page still shows it coming.
        conversations::chat_changed(app, &turn.plugin);
    }
    let mut shown = turn;
    shown.text = text.clone();
    // An answer for a message field goes there only as the user's own words may: the card says why not.
    // A part of one lost on the way too: it may be inserted as well.
    let why = match shown.draft.is_some() && !text.trim().is_empty() {
        true => match super::answer_draft_problem(app, &text) {
            Some(problem) => {
                shown.text = String::new();
                let refused = t(
                    app,
                    format!("Ответ нельзя вставить в поле: {problem}"),
                    format!("The answer cannot go in the field: {problem}"),
                );
                Some(match why {
                    Some(why) => format!("{why}. {refused}"),
                    None => refused,
                })
            }
            None => why,
        },
        false => why,
    };
    if let Some(e) = answer_event(&shown, state_now, why.clone()) {
        let _ = app.emit(PLUGINS_EVENT, e);
    }
    let outcome = match state_now {
        AnswerState::Done => "ok",
        AnswerState::Stopped => "cancelled",
        _ => "failed",
    };
    audit_in(app, shown.generation, &shown.plugin, "answer", None, outcome);
    if written.is_ok() && state_now == AnswerState::Done && shown.draft.is_none() {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            // Without the marks the chat draws it with, as of a message of Telemost.
            let text = mostik_core::markup::plain(&text, &Default::default());
            let said = format!("{}: {text}", shown.title);
            let place = (shown.plugin.as_str(), shown.install, shown.generation);
            super::chat::notify(&app, place, &shown.name, &[said]).await;
        });
    }
    next(app);
}

/// The runner's words `why`, said as its own.
fn runner_says(app: &AppHandle, why: &str) -> String {
    t(
        app,
        format!("Исполнитель сообщает: {why}"),
        format!("The runner says: {why}"),
    )
}

/// Why an answer stops.
pub(super) enum Halt {
    /// The user stops it: one being put is not stopped, it was not shown coming.
    Stop,
    /// The user closes its conversation: also one being put, made again for it or not.
    Closed,
    /// Its conversation went with a write of its chat, after which the chat gives this number: only an answer
    /// begun before. One begun after has it made again.
    Gone(u64),
}

/// Stops the answer of conversation `key` of plugin `id`, coming or waiting: what else stops with it says `why`.
pub(super) fn halt(app: &AppHandle, id: &str, key: &str, why: Halt) {
    let state = app.state::<AppState>();
    let upto = match why {
        Halt::Gone(upto) => Some(upto),
        Halt::Stop | Halt::Closed => None,
    };
    let turn = {
        let mut inner = lock(&state.plugins.talk.0);
        let any = inner.of(id, key);
        let turn = any.filter(|t| upto.is_none_or(|u| inner.turns.get(t).is_some_and(|t| t.n < u)));
        // One being put, not a turn yet: it is not asked, its conversation gone.
        let held = inner.held.iter().any(|(p, k)| p == id && k == key);
        if any.is_none() && held && !matches!(why, Halt::Stop) {
            match inner.cancelled.iter_mut().find(|(p, k, _)| p == id && k == key) {
                Some((_, _, had)) => *had = had.zip(upto).map(|(a, b)| a.max(b)),
                None => inner.cancelled.push((id.to_owned(), key.to_owned(), upto)),
            }
        }
        turn
    };
    if let Some(turn) = turn {
        stop_turn(app, turn);
    }
}

fn stop_turn(app: &AppHandle, id: u64) {
    let state = app.state::<AppState>();
    let waiting = {
        let mut inner = lock(&state.plugins.talk.0);
        let out = inner.runner.as_ref().map(|r| (r.number, r.out.clone()));
        let Some(turn) = inner.turns.get_mut(&id) else { return };
        // Stopped once: another stop says nothing new.
        if std::mem::replace(&mut turn.stopping, true) {
            return;
        }
        match (turn.sent, out) {
            (Some(sent), Some((number, out))) if sent == number => {
                tell_stop(app, &out, id, sent);
                false
            }
            _ => true,
        }
    };
    // One not sent yet ends here.
    if waiting {
        end(
            app,
            id,
            End::Done {
                session: None,
                at: None,
                stopped: true,
                text: None,
            },
        );
    }
}

/// Stops the turns of plugins turned off, removed or changed since they asked (see [`end`]): their places go
/// to the others.
pub(super) fn sweep(app: &AppHandle) {
    let state = app.state::<AppState>();
    let turns: Vec<(u64, String, u64)> = lock(&state.plugins.talk.0)
        .turns
        .iter()
        .map(|(id, t)| (*id, t.plugin.clone(), t.install))
        .collect();
    let gone: Vec<u64> = {
        let inner = lock(&state.plugins.inner);
        turns
            .into_iter()
            .filter(|(_, plugin, install)| inner.current(plugin, *install).is_none())
            .map(|(id, ..)| id)
            .collect()
    };
    for id in gone {
        stop_turn(app, id);
    }
}

/// Tells the runner to stop turn `id`, sent to it as `sent`. One that does not end it in [`STOP_GRACE`] loses
/// it: it holds a place of the few that may go.
fn tell_stop(app: &AppHandle, out: &mpsc::Sender<Vec<u8>>, id: u64, sent: u64) {
    let _ = out.try_send(runner::line(&ToRunner::Stop { id }));
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(STOP_GRACE).await;
        let still = lock(&app.state::<AppState>().plugins.talk.0)
            .turns
            .get(&id)
            .is_some_and(|t| (t.stopping || t.full) && t.sent == Some(sent));
        if still {
            let why = t(
                &app,
                "Исполнитель не остановил ответ".into(),
                "The runner did not stop the answer".into(),
            );
            end(&app, id, End::Lost(why));
        }
    });
}

/// The user stops an answer for a chat's field.
#[tauri::command]
pub async fn stop_answer(app: AppHandle, args: Args<cmd::StopAnswer>) -> Result<Out<cmd::StopAnswer>, String> {
    let TurnArgs { turn } = args;
    stop_turn(&app, turn);
    Ok(())
}

/// At the end of a session: the answers stop, and nothing of them is written.
pub(super) fn end_session(state: &AppState) {
    let mut inner = lock(&state.plugins.talk.0);
    let out = inner.runner.as_ref().map(|r| r.out.clone());
    for (id, turn) in std::mem::take(&mut inner.turns) {
        if let (Some(_), Some(out)) = (turn.sent, &out) {
            let _ = out.try_send(runner::line(&ToRunner::Stop { id }));
        }
    }
    inner.waiting.clear();
}

/// What the runner said about turn `id`.
fn heard(app: &AppHandle, number: u64, said: FromRunner) {
    let state = app.state::<AppState>();
    match said {
        FromRunner::Delta { id, text } => {
            let mut inner = lock(&state.plugins.talk.0);
            let out = inner.runner.as_ref().map(|r| r.out.clone());
            let Some(turn) = inner.turns.get_mut(&id).filter(|t| t.sent == Some(number)) else {
                return;
            };
            if turn.full {
                return;
            }
            turn.tail.push_str(runner::answer_cut(&text));
            let full = turn.settle(false);
            if full && let Some(out) = out {
                tell_stop(app, &out, id, number);
            }
        }
        FromRunner::Done {
            id,
            session,
            at,
            stopped,
            text,
        } if sent_on(app, id, number) => end(
            app,
            id,
            End::Done {
                // What names a session or a place in it is kept and sent back: only one of its form.
                session: session.filter(|s| runner::session_ok(s)),
                at: at.filter(|a| runner::session_ok(a)),
                stopped,
                text: text.map(|t| mostik_plugin_api::cleaned(&t, true, runner::MAX_ANSWER)),
            },
        ),
        FromRunner::Failed { id, why, session } if sent_on(app, id, number) => {
            // Mostik's line says whose words these are: the runner's, not Mostik's own.
            let why = mostik_plugin_api::cleaned(&why, false, runner::MAX_WHY);
            let why = runner_says(app, &why);
            let session = session.filter(|s| runner::session_ok(s));
            end(app, id, End::Failed { why, session });
        }
        FromRunner::Agents { agents } => {
            // The page is told only of a change: a runner saying the same again and again costs nothing.
            // Checked before the lock is taken; taken in at most AGENTS_PER_MINUTE a minute: each change has
            // the pictures drawn again. One past them is kept, and taken in once the minute allows.
            take_agents(app, number, Some(cleaned_agents(agents)));
        }
        _ => {}
    }
}

impl Runner {
    /// Takes in `agents` the runner told of, when the minute allows; else keeps them for later, and says how long
    /// to wait when nothing waits yet.
    fn take(&mut self, agents: Vec<AgentInfo>) -> Result<(), Option<Duration>> {
        const MINUTE: Duration = Duration::from_secs(60);
        while self.told.front().is_some_and(|t| t.elapsed() > MINUTE) {
            self.told.pop_front();
        }
        if self.told.len() < AGENTS_PER_MINUTE {
            self.told.push_back(Instant::now());
            self.agents = agents;
            self.later = None;
            return Ok(());
        }
        self.later = Some(agents);
        let first = !std::mem::replace(&mut self.waits, true);
        let wait = self
            .told
            .front()
            .map_or(Duration::ZERO, |t| MINUTE.saturating_sub(t.elapsed()));
        Err(first.then_some(wait + Duration::from_millis(50)))
    }
}

/// Takes in `agents` runner `number` told of, or with `None` those kept past the minute's, when it is still
/// connected.
fn take_agents(app: &AppHandle, number: u64, agents: Option<Vec<AgentInfo>>) {
    let state = app.state::<AppState>();
    let took = {
        let mut inner = lock(&state.plugins.talk.0);
        let Some(r) = inner.runner.as_mut().filter(|r| r.number == number) else {
            return;
        };
        let agents = match agents {
            Some(agents) => agents,
            None => {
                r.waits = false;
                let Some(agents) = r.later.take() else { return };
                agents
            }
        };
        if r.agents == agents {
            // The same as those it has: what was kept for later is older.
            r.later = None;
            return;
        }
        let took = r.take(agents);
        if took.is_ok() {
            inner.draw_faces();
            inner.know();
        }
        took
    };
    match took {
        Ok(()) => {
            save_known(app);
            changed(app);
            agent_chats_changed(app);
        }
        Err(Some(wait)) => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(wait).await;
                take_agents(&app, number, None);
            });
        }
        Err(None) => {}
    }
}

/// The chats of plugins that ask agents are shown again: the runner came, went, or has other agents, and so
/// their models and pictures.
fn agent_chats_changed(app: &AppHandle) {
    let state = app.state::<AppState>();
    let asking: Vec<String> = {
        let inner = lock(&state.plugins.inner);
        inner
            .plugins
            .iter()
            .filter(|e| e.record.permissions.contains(&Permission::Agents))
            .map(|e| e.record.id.clone())
            .collect()
    };
    for id in asking {
        conversations::chat_changed(app, &id);
    }
}

fn sent_on(app: &AppHandle, id: u64, number: u64) -> bool {
    let state = app.state::<AppState>();
    let inner = lock(&state.plugins.talk.0);
    inner.turns.get(&id).is_some_and(|t| t.sent == Some(number))
}

/// The agents as a runner told of them, its texts cleaned, those of bad IDs left out.
fn cleaned_agents(agents: Vec<AgentInfo>) -> Vec<AgentInfo> {
    let line = |s: &str, max: usize| mostik_plugin_api::cleaned(s, false, max);
    agents
        .into_iter()
        .filter(|a| runner::agent_id_ok(&a.id))
        .take(runner::MAX_AGENTS)
        .map(|a| AgentInfo {
            // Not a name of Mostik's (its own lines in a plugin's chat go under it), nor of Telemost's.
            title: Some(line(&a.title, limits::MAX_NAME))
                .filter(|t| !t.trim().is_empty() && !mostik_plugin_api::reserved_name(t))
                .or_else(|| Some(a.id.clone()).filter(|id| !mostik_plugin_api::reserved_name(id)))
                .unwrap_or_else(|| "agent".into()),
            version: a.version.map(|v| line(&v, limits::MAX_VERSION)),
            why: a.why.map(|w| line(&w, runner::MAX_WHY)),
            models: a
                .models
                .into_iter()
                .filter(|m| runner::agent_id_ok(m))
                .take(runner::MAX_MODELS)
                .collect(),
            profiles: a
                .profiles
                .into_iter()
                .filter(|p| runner::profile_ok(p))
                .take(runner::MAX_PROFILES)
                .collect(),
            icon: a.icon.filter(|i| mostik_plugin_api::icon_problem(i).is_none()),
            ..a
        })
        .collect()
}

/// The agents of the runner connected last, as it told them: what a new conversation's profile and model are
/// picked from while none is connected, after Mostik starts again too.
fn known(app: &AppHandle) -> Vec<AgentInfo> {
    let state = app.state::<AppState>();
    if let Some(known) = lock(&state.plugins.talk.0).known.clone() {
        return known;
    }
    // Read outside the lock, and cleaned as a runner's: the file is no more trusted than one.
    let read = dir(app)
        .ok()
        .and_then(|d| read_bounded(&d.join(KNOWN), MAX_KNOWN_FILE).ok())
        .and_then(|b| serde_json::from_slice::<Vec<AgentInfo>>(&b).ok())
        .map(cleaned_agents)
        .unwrap_or_default();
    lock(&state.plugins.talk.0).known.get_or_insert(read).clone()
}

/// [`keep_known`] off the runner's connection: what it says next is not held up by the disk.
fn save_known(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || keep_known(&app));
}

/// Saves the agents known (see [`Inner::know`]) when the disk does not have them yet: once more after a write
/// failed, too. The newest of them, whichever call comes last.
fn keep_known(app: &AppHandle) {
    // One at a time: the newest list is the one written last.
    static WRITING: StdMutex<()> = StdMutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let state = app.state::<AppState>();
    let (number, kept) = {
        let inner = lock(&state.plugins.talk.0);
        match &inner.known {
            Some(known) if inner.known_saved != inner.known_number => (inner.known_number, known.clone()),
            _ => return,
        }
    };
    let saved = dir(app)
        .ok()
        .zip(serde_json::to_vec(&kept).ok())
        .is_some_and(|(d, bytes)| write_atomic(&d.join(KNOWN), &bytes).is_ok());
    if saved {
        let mut inner = lock(&state.plugins.talk.0);
        inner.known_saved = inner.known_saved.max(number);
    }
}

/// The programs let in once for all, as [`RUNNERS`] has them.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Remembered {
    programs: Vec<Program>,
}

/// The programs of the file `bytes`, when it is the one Mostik wrote last, whose hash is `mark`: one changed
/// since, an older one put back, or one of before it was noted lets nobody in, and the user is asked again.
fn let_in_by(bytes: &[u8], mark: Option<&str>) -> Vec<Program> {
    if mark != Some(sha256_hex(bytes).as_str()) {
        return vec![];
    }
    serde_json::from_slice::<Remembered>(bytes).unwrap_or_default().programs
}

/// Reads the programs let in once for all, as the plugins are read. Waits for the password store.
pub(super) fn read_let_in(app: &AppHandle, dir: &std::path::Path, at: &str) {
    let Ok(bytes) = read_bounded(&dir.join(RUNNERS), MAX_RUNNERS_FILE) else {
        return;
    };
    let mark = crate::store::plugins_runners(at, crate::store::LOAD_WAIT).flatten();
    lock(&app.state::<AppState>().plugins.talk.0).let_in = let_in_by(&bytes, mark.as_deref());
}

/// What starts the runner in a terminal: the program let in last, when a file is there as it is shown (a shown
/// path may have lost a character, a space at its end, say), or the runner's name; the name too when it is that
/// program by `PATH`.
fn start_command(app: &AppHandle) -> String {
    let shown = remembered(app).into_iter().next().map(|p| p.shown);
    let program = shown.as_deref().and_then(|s| match s.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(rest)),
        None => Some(std::path::PathBuf::from(s)),
    });
    let program = program.filter(|p| p.is_file());
    if program
        .as_deref()
        .is_some_and(|p| by_name(p, std::env::var_os("PATH").as_deref()))
    {
        return mostik_ipc::plugins::RUNNER.into();
    }
    mostik_ipc::plugins::runner_command(shown.filter(|_| program.is_some()).as_deref())
}

/// Whether the shell starts `program` by the runner's name: the first runner in the folders of `path` (`PATH`)
/// is that file, or a link to it (the program as the system tells is the file linked to, of any name).
fn by_name(program: &std::path::Path, path: Option<&std::ffi::OsStr>) -> bool {
    let file = format!("{}{}", mostik_ipc::plugins::RUNNER, std::env::consts::EXE_SUFFIX);
    let runs = |p: &std::path::Path| {
        let Ok(meta) = std::fs::metadata(p) else {
            return false;
        };
        // Run by this user, as the shell asks: not by its mode alone, which may let only another run it.
        #[cfg(unix)]
        let runs = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(p.as_os_str()))
            .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0);
        #[cfg(not(unix))]
        let runs = true;
        meta.is_file() && runs
    };
    // A folder not from the root before it (an empty one is the shell's current folder) is another in each
    // terminal: which runner the name starts is not known then.
    let Some(first) = path.and_then(|path| {
        std::env::split_paths(path)
            .map(|d| d.is_absolute().then(|| d.join(&file)))
            .find(|p| p.as_deref().is_none_or(runs))
    }) else {
        return false;
    };
    match (first.map(std::fs::canonicalize), std::fs::canonicalize(program)) {
        (Some(Ok(first)), Ok(program)) => first == program,
        _ => false,
    }
}

/// Why nothing is asked without a runner, and how to start it.
fn not_running(app: &AppHandle) -> String {
    let command = start_command(app);
    t(
        app,
        format!("Исполнитель агентов не запущен: запустите в терминале {command}"),
        format!("The agent runner is not running: start {command} in a terminal"),
    )
}

fn remembered(app: &AppHandle) -> Vec<Program> {
    lock(&app.state::<AppState>().plugins.talk.0).let_in.clone()
}

/// Changes the programs let in, now and on the disk, one change at a time. Where it cannot be written, none is
/// left there: the next start asks about each again, rather than let in one forgotten now. Off the async
/// threads: the password store may take its time.
async fn remember(app: &AppHandle, f: impl FnOnce(&mut Vec<Program>) + Send + 'static) -> Result<(), String> {
    let app = app.clone();
    let write = move || {
        static WRITING: StdMutex<()> = StdMutex::new(());
        let _writing = lock(&WRITING);
        let programs = {
            let state = app.state::<AppState>();
            let mut inner = lock(&state.plugins.talk.0);
            f(&mut inner.let_in);
            inner.let_in.truncate(MAX_REMEMBERED);
            inner.let_in.clone()
        };
        let dir = dir(&app)?;
        let path = dir.join(RUNNERS);
        let bytes = serde_json::to_vec(&Remembered { programs }).map_err(|e| e.to_string())?;
        // The password store first: an older file is not taken from here on, whatever comes of the write.
        crate::store::set_plugins_runners(&place(&dir), &sha256_hex(&bytes))
            .and_then(|()| write_atomic(&path, &bytes))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&path);
            })
    };
    tauri::async_runtime::spawn_blocking(write)
        .await
        .map_err(|e| e.to_string())?
}

/// The runner as Preferences show it: where a plugin that is on may ask agents.
pub(super) fn info(app: &AppHandle, any: bool) -> Option<RunnerInfo> {
    if !any {
        return None;
    }
    let remembered = remembered(app).into_iter().map(|p| p.shown).collect();
    let state = app.state::<AppState>();
    // Only while it is not connected, when it is shown; looked at outside the lock: a program or a folder of
    // `PATH` on a slow disk holds nothing up.
    let connected = lock(&state.plugins.talk.0).runner.is_some();
    let mut command = if connected { String::new() } else { start_command(app) };
    let known = known(app);
    let mut inner = lock(&state.plugins.talk.0);
    // Gone in between: shown not connected, then with how to start it.
    if inner.runner.is_none() && connected {
        drop(inner);
        command = start_command(app);
        inner = lock(&state.plugins.talk.0);
    }
    let r = inner.runner.as_ref();
    let shown = |a: &AgentInfo| RunnerAgent {
        id: a.id.clone(),
        title: a.title.clone(),
        version: a.version.clone(),
        why: a.why.clone(),
        ready: a.ready,
        profile: a.profile,
        models: a.models.clone(),
        profiles: a.profiles.clone(),
    };
    Some(RunnerInfo {
        connected: r.is_some(),
        client: r.map(|r| r.client.clone()),
        program: r.and_then(|r| r.program.as_ref()).map(|p| p.shown.clone()),
        remembered,
        agents: r.map(|r| r.agents.iter().map(shown).collect()).unwrap_or_default(),
        known: match r {
            None => known.iter().map(shown).collect(),
            Some(_) => vec![],
        },
        // That of the last runner while none is: the one a new conversation has (see [`first_agent`]).
        first: r
            .map_or_else(|| first_of(&known), |r| first_of(&r.agents))
            .map(|a| a.title.clone()),
        command,
    })
}

/// The user forgets a program let in as a runner, by its path as shown (all that read so): it asks again, and
/// goes now if it is connected.
#[tauri::command]
pub async fn forget_runner(app: AppHandle, args: Args<cmd::ForgetRunner>) -> Result<Out<cmd::ForgetRunner>, String> {
    let RunnerArgs { program } = args;
    let gone = program.clone();
    let written = remember(&app, move |list| list.retain(|p| p.shown != gone)).await;
    // Forgotten now, whatever the disk says.
    disconnect_if(&app, |r| r.program.as_ref().is_some_and(|p| p.shown == program));
    let now = changed(&app);
    written.map(|()| now)
}

/// No plugin asks agents any more: the runner goes.
pub(super) fn disconnect(app: &AppHandle) {
    disconnect_if(app, |_| true);
}

/// The runner connected now goes, when it is `which`.
fn disconnect_if(app: &AppHandle, which: impl FnOnce(&Runner) -> bool) {
    let state = app.state::<AppState>();
    let gone = lock(&state.plugins.talk.0).runner.take_if(|r| which(r));
    if let Some(r) = gone {
        runner_gone(app, r.number);
    }
}

/// The runner of `number` went: its answers coming broke off.
fn runner_gone(app: &AppHandle, number: u64) {
    let state = app.state::<AppState>();
    let broken: Vec<u64> = {
        let inner = lock(&state.plugins.talk.0);
        inner
            .turns
            .iter()
            .filter(|(_, t)| t.sent == Some(number))
            .map(|(id, _)| *id)
            .collect()
    };
    let why = t(
        app,
        "Исполнитель агентов отключился".into(),
        "The agent runner disconnected".into(),
    );
    for id in broken {
        end(app, id, End::Lost(why.clone()));
    }
    changed(app);
    agent_chats_changed(app);
    // Those waiting go to the next runner, or are told there is none.
    next(app);
}

/// Why a runner that was let in is not taken.
#[derive(Debug, PartialEq)]
enum NotTaken {
    Another,
    /// The user forgot it since.
    Forgotten,
}

impl Inner {
    /// Whether the user let `program` in once for all. Never an interpreter: the next script it runs may be
    /// another.
    fn knows(&self, program: &Program) -> bool {
        !program.interpreter && self.let_in.iter().any(|p| p.id == program.id)
    }

    /// `runner` is the one connected from now on; its number. Looked at again under the lock it is taken under:
    /// the user may have forgotten it since it was let in, when there was none to disconnect.
    fn admit(&mut self, mut runner: Runner) -> Result<u64, NotTaken> {
        if self.runner.is_some() {
            return Err(NotTaken::Another);
        }
        // An interpreter is let in for this connection alone: there is nothing to forget.
        let of = |p: &Program| p.interpreter || self.knows(p);
        if !runner.program.as_ref().is_some_and(of) {
            return Err(NotTaken::Forgotten);
        }
        self.last += 1;
        runner.number = self.last;
        self.runner = Some(runner);
        self.draw_faces();
        self.know();
        Ok(self.last)
    }
}

/// A connection of a runner: `hello` its first line. Let in by the user, it takes turns until it ends.
pub(super) async fn serve<R, W>(app: &AppHandle, mut read: R, mut write: W, program: Option<Program>, hello: &str)
where
    R: AsyncBufRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let Ok(FromRunner::Hello {
        version,
        client,
        agents,
        ..
    }) = serde_json::from_str::<FromRunner>(hello)
    else {
        return;
    };
    let refuse = |why: String| runner::line(&ToRunner::Refused { why });
    if version != runner::VERSION {
        let why = format!("this Mostik speaks version {} to runners", runner::VERSION);
        let _ = write.write_all(&refuse(why)).await;
        return;
    }
    let client = super::agents::client_name(&client);
    let agents = cleaned_agents(agents);
    // Nothing is asked of the user while no plugin would ask agents, or while a runner is connected already.
    if let Some(why) = no_room(app) {
        let _ = write.write_all(&refuse(why)).await;
        return;
    }
    if let Err(why) = let_in(app, &client, program.as_ref(), &agents).await {
        let _ = write.write_all(&refuse(why)).await;
        return;
    }
    let (out, lines) = mpsc::channel::<Vec<u8>>(256);
    let ended = Arc::new(tokio::sync::Notify::new());
    let runner = Runner {
        number: 0,
        client,
        program,
        agents,
        told: std::collections::VecDeque::new(),
        later: None,
        waits: false,
        out: out.clone(),
        end: ended.clone(),
    };
    let taken = lock(&app.state::<AppState>().plugins.talk.0).admit(runner);
    let number = match taken {
        Ok(number) => number,
        Err(why) => {
            let why = match why {
                NotTaken::Another => t(
                    app,
                    "Уже подключён другой исполнитель".into(),
                    "Another runner is connected".into(),
                ),
                NotTaken::Forgotten => t(
                    app,
                    "Пользователь не впустил исполнитель".into(),
                    "The user did not let the runner in".into(),
                ),
            };
            let _ = write.write_all(&refuse(why)).await;
            return;
        }
    };
    let mut writer = tauri::async_runtime::spawn(write_lines(write, lines, WRITE_WAIT));
    let _ = out
        .send(runner::line(&ToRunner::Welcome {
            version: runner::VERSION,
        }))
        .await;
    // After its welcome, and off its connection: nothing on the disk holds that up.
    save_known(app);
    changed(app);
    agent_chats_changed(app);
    next(app);
    // Lines come from a task of their own: a line half read is not lost when the runner is ended meanwhile.
    let (lines_in, mut heard_lines) = mpsc::channel::<String>(64);
    let reader = tauri::async_runtime::spawn(async move {
        while let Ok(Some(line)) = crate::mcp::wire::read_line(&mut read, runner::MAX_LINE).await {
            if lines_in.send(line).await.is_err() {
                break;
            }
        }
    });
    drop(out);
    loop {
        let line = tokio::select! {
            line = heard_lines.recv() => line,
            // Forgotten, or no plugin asks any more: the connection ends, and the runner learns it.
            () = ended.notified() => None,
            // It takes nothing more: no question reaches it, and its answers coming would come forever.
            _ = &mut writer => None,
        };
        let Some(line) = line else { break };
        let Ok(said) = serde_json::from_str::<FromRunner>(&line) else {
            continue;
        };
        // Gone meanwhile: the user forgot it, or no plugin asks.
        if lock(&app.state::<AppState>().plugins.talk.0)
            .runner
            .as_ref()
            .is_none_or(|r| r.number != number)
        {
            break;
        }
        heard(app, number, said);
    }
    reader.abort();
    writer.abort();
    disconnect_if(app, |r| r.number == number);
}

/// Sends `lines` to a runner, each within `wait`: ends when one does not go.
async fn write_lines(mut write: impl AsyncWrite + Unpin, mut lines: mpsc::Receiver<Vec<u8>>, wait: Duration) {
    while let Some(line) = lines.recv().await {
        let sent = tokio::time::timeout(wait, write.write_all(&line)).await;
        if !matches!(sent, Ok(Ok(()))) {
            break;
        }
    }
}

/// Why a runner may not connect now: no plugin that is on asks agents, or another runner is connected.
fn no_room(app: &AppHandle) -> Option<String> {
    let state = app.state::<AppState>();
    let asks = lock(&state.plugins.inner).plugins.iter().any(|e| {
        e.record.enabled && e.plugin.is_some() && e.record.permissions.contains(&mostik_plugin_api::Permission::Agents)
    });
    if !asks {
        return Some(t(
            app,
            "Ни один включённый плагин не спрашивает ИИ-агентов".into(),
            "No plugin that is on asks AI agents".into(),
        ));
    }
    lock(&state.plugins.talk.0).runner.is_some().then(|| {
        t(
            app,
            "Уже подключён другой исполнитель".into(),
            "Another runner is connected".into(),
        )
    })
}

/// Whether the user lets program `program`, calling itself `client`, in as the runner: once for all, asked in a
/// window of the system the first time; an interpreter each time, as which script it runs is not known. A program
/// Mostik cannot tell is not let in: it could not be named in
/// the window, nor forgotten later.
async fn let_in(app: &AppHandle, client: &str, program: Option<&Program>, agents: &[AgentInfo]) -> Result<(), String> {
    let state = app.state::<AppState>();
    let Some(program) = program.cloned() else {
        return Err(t(
            app,
            "Мостик не может узнать программу исполнителя".into(),
            "Mostik cannot tell the runner's program".into(),
        ));
    };
    {
        let mut inner = lock(&state.plugins.talk.0);
        if inner.knows(&program) {
            return Ok(());
        }
        if inner.refused.contains(&program.id) {
            return Err(t(
                app,
                "Пользователь не впустил исполнитель".into(),
                "The user did not let the runner in".into(),
            ));
        }
        if inner.asking {
            return Err(t(
                app,
                "Мостик уже спрашивает о другом исполнителе".into(),
                "Mostik is asking about another runner".into(),
            ));
        }
        inner.asking = true;
    }
    let listed: Vec<String> = agents
        .iter()
        .map(|a| match &a.version {
            Some(v) => format!("{} {v}", a.title),
            None => a.title.clone(),
        })
        .collect();
    let mut parts = vec![
        Part::Line(t(
            app,
            format!("«{client}» хочет запускать ИИ-агентов для плагинов."),
            format!("“{client}” wants to run AI agents for plugins."),
        )),
        Part::Small(program.shown.clone()),
    ];
    if program.interpreter {
        parts.push(Part::Line(t(
            app,
            "Это интерпретатор: Мостик не видит, какой скрипт он выполняет, и спросит снова при следующем \
             подключении."
                .into(),
            "This is an interpreter: Mostik cannot see which script it runs, so it will ask again at the next \
             connection."
                .into(),
        )));
    }
    if !listed.is_empty() {
        parts.push(Part::Line(t(
            app,
            format!("Агенты: {}", listed.join(", ")),
            format!("Agents: {}", listed.join(", ")),
        )));
    }
    parts.push(Part::Line(t(
        app,
        "Плагины с правом «ИИ-агенты» смогут их спрашивать.".into(),
        "Plugins with the AI agents permission will ask them.".into(),
    )));
    let ask = window::Ask {
        title: t(app, "Исполнитель агентов".into(), "Agent runner".into()),
        about: None,
        parts,
        first: t(app, "Не впускать".into(), "Refuse".into()),
        second: t(app, "Впустить".into(), "Let in".into()),
    };
    // One window of the plugins at a time, not queued behind another: it would come up in its place and take
    // a click meant for that one.
    let choice = match state.plugins.lifecycle.try_lock() {
        Ok(_one) => Some(window::ask(app, ask).await),
        Err(_) => None,
    };
    let allowed = choice == Some(window::Choice::Second);
    {
        let mut inner = lock(&state.plugins.talk.0);
        inner.asking = false;
        if choice.is_some() && !allowed && inner.refused.len() < MAX_REFUSED {
            inner.refused.insert(program.id.clone());
        }
    }
    if choice.is_none() {
        return Err(t(
            app,
            "Мостик сейчас спрашивает о другом: подключитесь позже".into(),
            "Mostik is asking about something else: connect later".into(),
        ));
    }
    // What was so when the window came may not be so now: the plugin turned off, another runner come.
    if let Some(why) = no_room(app).filter(|_| allowed) {
        return Err(why);
    }
    if !allowed {
        return Err(t(
            app,
            "Пользователь не впустил исполнитель".into(),
            "The user did not let the runner in".into(),
        ));
    }
    if program.interpreter {
        return Ok(());
    }
    let _ = remember(app, move |list| {
        list.retain(|p| p.id != program.id);
        list.insert(0, program);
    })
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_runner_is_started_by_its_name_when_path_finds_it_first() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("mostik-by-name-{}", std::process::id()));
        let (a, b, c) = (root.join("a"), root.join("b"), root.join("c"));
        for d in [&a, &b, &c] {
            std::fs::create_dir_all(d).unwrap();
        }
        let put = |d: &std::path::Path, mode: u32| {
            let p = d.join("mostik-agents");
            std::fs::write(&p, b"").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
            p
        };
        let (pa, pb, pc) = (put(&a, 0o755), put(&b, 0o755), put(&c, 0o644));
        let link = root.join("link");
        std::os::unix::fs::symlink(&a, &link).unwrap();
        let path = |dirs: &[&std::path::Path]| std::env::join_paths(dirs).unwrap();
        assert!(by_name(&pa, Some(&path(&[&a, &b]))));
        assert!(!by_name(&pb, Some(&path(&[&a, &b]))), "another runner comes first");
        assert!(by_name(&pb, Some(&path(&[&c, &b]))), "one that does not run is passed");
        assert!(!by_name(&pc, Some(&path(&[&c]))));
        assert!(
            by_name(&link.join("mostik-agents"), Some(&path(&[&a]))),
            "the same file by a link"
        );
        assert!(!by_name(&pa, Some(&path(&[&b]))));
        assert!(!by_name(&pa, None));
        assert!(
            !by_name(&pa, Some(&path(&[std::path::Path::new("bin"), &a]))),
            "a relative folder before it"
        );
        assert!(
            !by_name(&pa, Some(std::ffi::OsStr::new(&format!(":{}", a.display())))),
            "the current folder before it"
        );
        assert!(
            by_name(&pa, Some(&path(&[&a, std::path::Path::new("bin")]))),
            "a relative folder after it"
        );
        let versioned = root.join("mostik-agents-0.2.1");
        std::fs::copy(&pa, &versioned).unwrap();
        let d = root.join("d");
        std::fs::create_dir_all(&d).unwrap();
        std::os::unix::fs::symlink(&versioned, d.join("mostik-agents")).unwrap();
        assert!(
            by_name(&versioned, Some(&path(&[&d]))),
            "a link of the name to a file of another"
        );
        assert!(!by_name(&versioned, Some(&path(&[&root]))), "no file of the name");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_the_list_of_runners_written_last_lets_them_in() {
        let program = |id: &str| Program {
            shown: "~/bin/mostik-agents".into(),
            id: id.into(),
            interpreter: false,
        };
        let file = |ids: &[&str]| {
            let programs = ids.iter().map(|id| program(id)).collect();
            serde_json::to_vec(&Remembered { programs }).unwrap()
        };
        let (before, now) = (file(&["a", "b"]), file(&["a"]));
        let mark = sha256_hex(&now);
        assert_eq!(let_in_by(&now, Some(&mark)), [program("a")]);
        // The one before the user forgot a program, put back; one written by something else; none noted.
        assert!(let_in_by(&before, Some(&mark)).is_empty());
        assert!(let_in_by(&file(&["a", "c"]), Some(&mark)).is_empty());
        assert!(let_in_by(&now, None).is_empty());
        // Of before programs were told by their whole path.
        let old = br#"{"programs":["~/bin/mostik-agents"]}"#;
        assert!(let_in_by(old, Some(&sha256_hex(old))).is_empty());
    }

    #[test]
    fn a_runner_forgotten_before_it_is_taken_is_not() {
        let program = |id: &str| Program {
            shown: "~/bin/mostik-agents".into(),
            id: id.into(),
            interpreter: false,
        };
        let runner = |program: Option<Program>| Runner {
            number: 0,
            client: "mostik-agents".into(),
            program,
            agents: vec![],
            told: std::collections::VecDeque::new(),
            later: None,
            waits: false,
            out: mpsc::channel(1).0,
            end: Arc::new(tokio::sync::Notify::new()),
        };
        let mut inner = Inner {
            let_in: vec![program("a"), program("b")],
            ..Inner::default()
        };
        // Let in, and forgotten before its connection is taken.
        inner.let_in.retain(|p| p.id != "a");
        assert_eq!(inner.admit(runner(Some(program("a")))), Err(NotTaken::Forgotten));
        assert_eq!(inner.admit(runner(None)), Err(NotTaken::Forgotten));
        assert!(inner.runner.is_none());
        let number = inner.admit(runner(Some(program("b")))).unwrap();
        assert_eq!(inner.runner.as_ref().map(|r| r.number), Some(number));
        assert_eq!(inner.admit(runner(Some(program("b")))), Err(NotTaken::Another));
        // An interpreter is asked about each time, also one in the list; then it is taken for that once.
        inner.runner = None;
        let script = Program {
            interpreter: true,
            ..program("b")
        };
        assert!(inner.knows(&program("b")) && !inner.knows(&script));
        assert!(inner.admit(runner(Some(script))).is_ok());
    }

    #[tokio::test]
    async fn a_runner_that_reads_nothing_is_gone() {
        use tokio::io::AsyncReadExt;
        let (ours, mut theirs) = tokio::io::duplex(16);
        let (out, lines) = mpsc::channel(4);
        let writer = tokio::spawn(write_lines(ours, lines, Duration::from_millis(200)));
        out.send(b"short\n".to_vec()).await.unwrap();
        let mut got = [0; 6];
        theirs.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"short\n");
        // Its side stays open and takes no more than the pipe holds.
        out.send(vec![b'x'; 64]).await.unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(10), writer).await;
        assert!(ended.is_ok_and(|w| w.is_ok()));
        assert!(out.is_closed());
        drop(theirs);
    }

    #[test]
    fn what_a_runner_tells_of_its_agents_is_cleaned() {
        let agents = cleaned_agents(vec![
            AgentInfo {
                id: "claude".into(),
                title: "Claude\u{202e}".into(),
                models: vec!["opus".into(), "--help".into(), "a b".into()],
                ready: true,
                icon: Some("bm90IGEgUE5H".into()),
                ..AgentInfo::default()
            },
            AgentInfo {
                id: "-x".into(),
                title: "X".into(),
                ..AgentInfo::default()
            },
            AgentInfo {
                id: "empty".into(),
                title: " ".into(),
                ..AgentInfo::default()
            },
        ]);
        assert_eq!(agents.len(), 2);
        assert_eq!(agents[0].title, "Claude");
        assert_eq!(agents[0].models, ["opus"]);
        assert_eq!(agents[0].icon, None);
        assert_eq!(agents[1].title, "empty");
    }
}
