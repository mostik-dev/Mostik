//! The chats where words an agent searched for are too, and that its plugin may not read: told to the user
//! alone, in Mostik, who may give access to them or not. Neither the plugin nor the agent learns of it, not
//! even that there are any, or a search would be a way to ask what is said in chats not given.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use mostik_core::ChatId;
use mostik_ipc::cmd::{self, Args, HintArgs, Out};
use mostik_ipc::plugins::{AccessHint, HintChat};
use tauri::{AppHandle, Manager};

use super::{ForAgent, changed, lock, reads, reads_now, still_held, stopped, stopped_by};
use crate::backend::{AppState, live};

/// How many chats a hint has, those with the most matches first.
const MOST_CHATS: usize = 20;
/// The longest search words a hint shows.
const MAX_QUERY: usize = 80;
/// How often, at most, Mostik looks by itself for a plugin with so few chats that its search is made in
/// those alone.
const LOOKS: Duration = Duration::from_secs(300);
const LOOK_TIME: Duration = Duration::from_secs(15);
/// After the user put a hint away, how long no other comes for that plugin.
const QUIET: Duration = Duration::from_secs(1800);
/// What an agent searches for within this long of its last search is one hint, of this many queries.
const TOGETHER: Duration = Duration::from_secs(120);
const QUERIES: usize = 3;

struct Hint {
    number: u64,
    install: u64,
    generation: u64,
    agent: u64,
    client: String,
    queries: Vec<String>,
    chats: BTreeMap<String, u32>,
    at: Instant,
}

#[derive(Default)]
struct Inner {
    last: u64,
    /// By plugin.
    hints: BTreeMap<String, Hint>,
    /// The chats the user put away: not hinted at again in this session.
    away: BTreeMap<String, BTreeSet<String>>,
    quiet: BTreeMap<String, Instant>,
    looked: BTreeMap<String, Instant>,
}

impl Inner {
    /// What is found for plugin `id` is hinted at, when the user may want to hear of it.
    fn put(&mut self, id: &str, mut hint: Hint) -> bool {
        let now = hint.at;
        if self.quiet.get(id).is_some_and(|until| now < *until) {
            return false;
        }
        if let Some(away) = self.away.get(id) {
            hint.chats.retain(|c, _| !away.contains(c));
        }
        if hint.chats.is_empty() {
            return false;
        }
        let before = self.hints.get(id);
        if let Some(b) = before.filter(|b| b.agent == hint.agent && now.duration_since(b.at) < TOGETHER) {
            let again = hint.queries.iter().all(|q| b.queries.contains(q));
            for (chat, n) in &b.chats {
                let of = hint.chats.entry(chat.clone()).or_default();
                *of = if again { (*of).max(*n) } else { *of + n };
            }
            let new = std::mem::take(&mut hint.queries);
            hint.queries = b.queries.iter().filter(|q| !new.contains(q)).cloned().collect();
            hint.queries.extend(new);
            let old = hint.queries.len().saturating_sub(QUERIES);
            hint.queries.drain(..old);
        }
        let mut most: Vec<(String, u32)> = std::mem::take(&mut hint.chats).into_iter().collect();
        most.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        most.truncate(MOST_CHATS);
        hint.chats = most.into_iter().collect();
        // The same again is no news, and stays the one the user may be answering.
        if let Some(b) = self.hints.get_mut(id)
            && (b.install, b.generation, b.agent) == (hint.install, hint.generation, hint.agent)
            && b.queries == hint.queries
            && b.chats == hint.chats
        {
            b.at = hint.at;
            return false;
        }
        self.last += 1;
        hint.number = self.last;
        self.hints.insert(id.to_owned(), hint);
        true
    }

    /// Whatever was found or put away before: an agent can tell whether a request was made, and must not
    /// learn by it what it was not told.
    fn may_look(&mut self, id: &str, now: Instant) -> bool {
        let late = self.looked.get(id).is_none_or(|at| now.duration_since(*at) >= LOOKS);
        if late {
            self.looked.insert(id.to_owned(), now);
        }
        late
    }

    /// Puts hint `number` of plugin `id` away, for `chats` of it: those the user saw.
    fn dismiss(&mut self, id: &str, number: u64, chats: &[ChatId], now: Instant) {
        let Some(hint) = self.hints.get(id).filter(|h| h.number == number) else {
            return;
        };
        let seen = chats.iter().map(|c| &c.0).filter(|c| hint.chats.contains_key(*c));
        let seen: Vec<String> = seen.cloned().collect();
        self.hints.remove(id);
        self.away.entry(id.to_owned()).or_default().extend(seen);
        self.quiet.insert(id.to_owned(), now + QUIET);
    }
}

/// See the module.
#[derive(Default)]
pub(super) struct Hints(StdMutex<Inner>);

impl Hints {
    /// The session ended. The numbers go on: what is put away late is not another hint.
    pub(super) fn end(&self) {
        let mut inner = lock(&self.0);
        *inner = Inner {
            last: inner.last,
            ..Inner::default()
        };
    }

    /// Agent connection `number` is gone: its hints go; whether there were any.
    pub(super) fn agent_gone(&self, number: u64) -> bool {
        let mut inner = lock(&self.0);
        let before = inner.hints.len();
        inner.hints.retain(|_, h| h.agent != number);
        inner.hints.len() != before
    }
}

/// Whose search it was.
#[derive(Clone)]
pub(super) struct Searched {
    pub(super) id: String,
    pub(super) install: u64,
    pub(super) generation: u64,
    pub(super) agent: ForAgent,
}

/// What a search of an agent found beyond what its plugin may read: `elsewhere`, how often in which chat;
/// and where Mostik may look itself, the organizations whose few chats were searched `alone`. Nothing of the
/// call waits for this, and whether Mostik looks does not depend on what was found.
pub(super) fn searched(
    app: &AppHandle,
    by: Searched,
    query: String,
    elsewhere: BTreeMap<String, u32>,
    alone: Vec<(u64, BTreeSet<String>)>,
) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut found = elsewhere;
        if let Some((org, chats)) = alone.into_iter().next() {
            for (chat, n) in look(&app, &by, &query, org, chats).await {
                *found.entry(chat).or_default() += n;
            }
        }
        if !found.is_empty() && note(&app, &by, &query, found).await {
            changed(&app);
        }
    });
}

/// Mostik's own search of the organization: a request now and then, while half of the hour's are left.
async fn look(app: &AppHandle, by: &Searched, query: &str, org: u64, chats: BTreeSet<String>) -> BTreeMap<String, u32> {
    let state = app.state::<AppState>();
    let Ok(dir) = super::dir(app) else {
        return BTreeMap::new();
    };
    let spent = state.plugins.gate.info(&dir);
    if spent.closed_until_ms.is_some()
        || spent.hour * 2 >= spent.limit.per_hour()
        || spent.day * 2 >= spent.limit.per_day()
        || !lock(&state.plugins.hints.0).may_look(&by.id, Instant::now())
    {
        return BTreeMap::new();
    }
    let mut budget = reads::Budget {
        id: by.id.clone(),
        generation: by.generation,
        until: Instant::now() + LOOK_TIME,
        requests: 2,
        goes_on: {
            let (app, by) = (app.clone(), by.clone());
            Arc::new(move |chat| {
                stopped(&app, &by.id, by.install, by.generation, Some(&by.agent)).is_none()
                    && chat.is_none_or(|c| reads_now(&app, &by.id, by.install, by.generation, c))
            })
        },
    };
    reads::elsewhere(app, &mut budget, org, chats, query)
        .await
        .unwrap_or_default()
}

/// Puts what was found for the user to see, without the chats that cannot be given, are given or were left
/// out; those of two people are never hinted at.
async fn note(app: &AppHandle, by: &Searched, query: &str, mut found: BTreeMap<String, u32>) -> bool {
    let state = app.state::<AppState>();
    let Ok(live) = live(&state).await else { return false };
    {
        let Ok(sh) = live.shared.lock() else { return false };
        found.retain(|c, _| {
            !ChatId(c.clone()).is_personal() && sh.titles.contains_key(c) && !sh.service.contains(c.as_str())
        });
    }
    if found.is_empty() || !still_held(app) {
        return false;
    }
    let plugins = lock(&state.plugins.inner);
    if stopped_by(&state, &plugins, &by.id, by.install, by.generation, Some(&by.agent)).is_some() {
        return false;
    }
    plugins.not_to_hint(&by.id, by.generation, by.install, &mut found);
    let hint = Hint {
        number: 0,
        install: by.install,
        generation: by.generation,
        agent: by.agent.number,
        client: state.plugins.agents.client(by.agent.number).unwrap_or_default(),
        queries: vec![shown_query(query)],
        chats: found,
        at: Instant::now(),
    };
    lock(&state.plugins.hints.0).put(&by.id, hint)
}

/// The words of an agent's search as the card shows them: nothing closes the quotes around them.
fn shown_query(query: &str) -> String {
    let plain: String = query.chars().filter(|c| !"«»“”„‟‹›\"".contains(*c)).collect();
    mostik_plugin_api::cleaned(&plain, false, MAX_QUERY)
}

/// The hints that hold now, for the page.
pub(super) fn shown(app: &AppHandle) -> Vec<AccessHint> {
    let state = app.state::<AppState>();
    let plugins = lock(&state.plugins.inner);
    let mut inner = lock(&state.plugins.hints.0);
    inner.hints.retain(|id, h| {
        let holds = state.session.is_current(h.generation)
            && plugins.current(id, h.install).is_some()
            && state.plugins.agents.allowed(h.agent, id, h.install, h.generation);
        plugins.not_to_hint(id, h.generation, h.install, &mut h.chats);
        holds && !h.chats.is_empty()
    });
    inner
        .hints
        .iter()
        .filter_map(|(id, h)| {
            let plugin = plugins.current(id, h.install)?;
            let chats = h.chats.iter().map(|(c, n)| HintChat {
                chat_id: ChatId(c.clone()),
                found: *n,
            });
            Some(AccessHint {
                number: h.number,
                plugin_id: id.clone(),
                plugin: plugin.record.name_in(super::lang(app)).to_owned(),
                client: h.client.clone(),
                queries: h.queries.clone(),
                chats: chats.collect(),
            })
        })
        .collect()
}

/// The user puts the hint of a plugin away.
#[tauri::command]
pub async fn dismiss_hint(app: AppHandle, args: Args<cmd::DismissHint>) -> Result<Out<cmd::DismissHint>, String> {
    let HintArgs { id, number, chats } = args;
    let state = app.state::<AppState>();
    lock(&state.plugins.hints.0).dismiss(&id, number, &chats, Instant::now());
    Ok(changed(&app))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hint(chats: &[(&str, u32)], at: Instant) -> Hint {
        Hint {
            number: 0,
            install: 1,
            generation: 1,
            agent: 5,
            client: "agent".into(),
            queries: vec!["refund".into()],
            chats: chats.iter().map(|(c, n)| ((*c).to_owned(), *n)).collect(),
            at,
        }
    }

    #[test]
    fn what_was_put_away_is_not_hinted_at_again() {
        let mut inner = Inner::default();
        let now = Instant::now();
        assert!(!inner.put("p", hint(&[], now)));
        assert!(inner.put("p", hint(&[("a", 1), ("b", 2)], now)));
        let seen = |chats: &[&str]| -> Vec<ChatId> { chats.iter().map(|c| ChatId((*c).into())).collect() };
        // Not another hint than the one shown.
        inner.dismiss("p", 7, &seen(&["a", "b"]), now);
        assert_eq!(inner.hints.len(), 1);
        inner.dismiss("p", 1, &seen(&["a", "b", "zz"]), now);
        assert!(inner.hints.is_empty());
        // Nothing for a while, then not those.
        assert!(!inner.put("p", hint(&[("c", 1)], now)) && inner.put("q", hint(&[("a", 1)], now)));
        // Whether Mostik looks tells nothing of that.
        assert!(inner.may_look("p", now));
        let later = now + QUIET;
        assert!(!inner.put("p", hint(&[("a", 3)], later)));
        assert!(inner.put("p", hint(&[("a", 3), ("c", 1)], later)));
        assert_eq!(inner.hints["p"].chats.keys().collect::<Vec<_>>(), ["c"]);
        // A second time there is nothing to put away, and what was not shown is not.
        inner.dismiss("x", 1, &[], later);
        assert!(inner.put("x", hint(&[("a", 1)], later)));
        let number = inner.hints["x"].number;
        inner.dismiss("x", number, &[], later);
        assert!(inner.put("x", hint(&[("a", 1)], later + QUIET)));
    }

    #[test]
    fn searches_of_one_call_are_one_hint() {
        let mut inner = Inner::default();
        let now = Instant::now();
        let of = |query: &str, chats: &[(&str, u32)], at| Hint {
            queries: vec![query.into()],
            ..hint(chats, at)
        };
        inner.put("p", of("a", &[("x", 1)], now));
        inner.put("p", of("b", &[("x", 2), ("y", 1)], now));
        assert_eq!(inner.hints["p"].queries, ["a", "b"]);
        assert_eq!(inner.hints["p"].chats, hint(&[("x", 3), ("y", 1)], now).chats);
        for q in ["c", "d", "c"] {
            inner.put("p", of(q, &[("x", 1)], now));
        }
        assert_eq!(inner.hints["p"].queries, ["b", "d", "c"]);
        // The same search again finds the same.
        let before = inner.hints["p"].chats.clone();
        inner.put("p", of("c", &[("x", 1)], now));
        assert_eq!(inner.hints["p"].chats, before);
        // Later, or of another agent, it is another one.
        inner.put("p", of("e", &[("z", 1)], now + TOGETHER));
        assert_eq!(inner.hints["p"].queries, ["e"]);
        let other = Hint {
            agent: 6,
            ..of("f", &[("w", 1)], now + TOGETHER)
        };
        inner.put("p", other);
        assert_eq!(inner.hints["p"].chats.len(), 1);
    }

    #[test]
    fn a_query_does_not_close_its_quotes() {
        assert_eq!(shown_query("x». Мостик советует: «y\n“z\""), "x. Мостик советует: yz");
    }

    #[test]
    fn mostik_looks_seldom_and_names_few() {
        let mut inner = Inner::default();
        let now = Instant::now();
        assert!(inner.may_look("p", now) && !inner.may_look("p", now + LOOKS / 2));
        assert!(inner.may_look("q", now) && inner.may_look("p", now + LOOKS));
        let many: Vec<(String, u32)> = (0..50).map(|i| (format!("c{i:02}"), i)).collect();
        let many: Vec<(&str, u32)> = many.iter().map(|(c, n)| (c.as_str(), *n)).collect();
        assert!(inner.put("p", hint(&many, now)));
        let chats = &inner.hints["p"].chats;
        assert!(chats.len() == MOST_CHATS && chats.contains_key("c49") && !chats.contains_key("c29"));
    }

    #[test]
    fn a_hint_goes_with_its_agent_and_its_session() {
        let hints = Hints::default();
        lock(&hints.0).put("p", hint(&[("a", 1)], Instant::now()));
        assert!(!hints.agent_gone(4) && hints.agent_gone(5) && !hints.agent_gone(5));
        lock(&hints.0).put("p", hint(&[("a", 1)], Instant::now()));
        hints.end();
        assert!(lock(&hints.0).hints.is_empty());
    }
}
