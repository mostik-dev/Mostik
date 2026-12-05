//! Conversations with AI agents in the chat of a plugin that asks them ([`Permission::Agents`]): each a tab of
//! the chat, with its agent, model and the agent's session, kept in the chat's file. The answers come through the
//! runner (see [`super::super::talk`]); here they are put and kept. At most [`limits::MAX_CONVERSATIONS`]: a new
//! one past them closes the one left longest ago that has no answer coming. An answer may have a thread ("Ответить
//! в треде"): a conversation that goes on from it in a session of its own, shown by the answer and not as a tab,
//! at most [`MAX_THREADS`] in a chat; it closes with the conversation of its answer. One level: a thread's answers
//! have none.

use mostik_ipc::cmd::{ConversationArgs, ForkArgs, ModelArgs};
use mostik_plugin_api::runner::Fork;

use super::*;

/// The longest a title made of a message is, in characters.
const TITLE: usize = 40;
/// The most threads of a chat: a new one past them closes the one left longest ago that has no answer coming.
const MAX_THREADS: usize = 16;

/// What a turn needs of its conversation: the answer's number in the chat, the agent, its model and where it
/// goes on from.
pub(in crate::backend::plugins) struct Begun {
    pub n: u64,
    pub agent: String,
    pub model: Option<String>,
    pub session: Option<String>,
    pub fork: Option<Fork>,
    pub profile: Option<String>,
    pub title: String,
    /// The agent did not get a question of it since its last one that went whole.
    pub missed: bool,
    /// The conversation was made for it.
    pub made: bool,
}

/// A title of `text`: its first line, cut.
fn title_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("…");
    let line = mostik_plugin_api::cleaned(line, false, 200);
    match line.chars().count() > TITLE {
        true => format!("{}…", line.chars().take(TITLE - 1).collect::<String>().trim_end()),
        false => line,
    }
}

impl ChatFile {
    fn conv(&mut self, key: &str) -> Option<&mut Conv> {
        self.conversations.iter_mut().find(|c| c.key == key)
    }

    /// A key no conversation has.
    fn new_key(&self) -> String {
        let mut n = self.next.max(1);
        loop {
            let key = format!("c{n}");
            if !self.conversations.iter().any(|c| c.key == key) {
                return key;
            }
            n += 1;
        }
    }

    /// The agent did not get a question of conversation `key`.
    fn miss(&mut self, key: &str) {
        if let Some(c) = self.conv(key) {
            c.missed = true;
        }
    }

    /// The answers of conversation `key` that were coming or waiting when Mostik or its session ended are lost,
    /// and so the agent missed their questions. Only when nothing comes in it.
    fn lose_left(&mut self, key: &str) {
        let mut left = false;
        for p in self.posts.iter_mut().filter(|p| p.conversation.as_deref() == Some(key)) {
            if let Some(a) = p
                .answer
                .as_mut()
                .filter(|a| matches!(a.state, AnswerState::Waiting | AnswerState::Going))
            {
                a.state = AnswerState::Lost;
                left = true;
            }
        }
        if left {
            self.miss(key);
        }
    }

    /// A turn of conversation `key` begins, the conversation held for it (nothing else comes in it): whether
    /// the agent missed a question of it since its last whole one, made up for by this one when it is `whole`.
    /// A turn that began and never ended (Mostik or its session ended meanwhile) was missed.
    fn turn_begins(&mut self, key: &str, whole: bool) -> bool {
        self.lose_left(key);
        let Some(c) = self.conv(key) else { return false };
        c.missed |= c.asking;
        c.asking = true;
        c.took(whole)
    }

    /// How many days a conversation stays after it was last written in.
    pub(super) fn keep_days(&self) -> u8 {
        self.keep
            .filter(|d| mostik_ipc::plugins::KEEP_DAYS.contains(d))
            .unwrap_or(mostik_ipc::plugins::KEEP_DAYS_DEFAULT)
    }

    /// Whether conversation `c` stayed its time at `now` (microseconds): nothing was written in it for longer.
    pub(super) fn stale(&self, c: &Conv, now: u64) -> bool {
        now.saturating_sub(c.last) > u64::from(self.keep_days()) * 86_400 * 1_000_000
    }

    /// The threads of the answers of conversation `key`.
    fn threads_of<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a Conv> + 'a {
        self.conversations
            .iter()
            .filter(move |c| c.thread && c.origin.as_ref().is_some_and(|(of, _)| of == key))
    }

    /// Whether conversation `c` stays: it did not stay its time, or has an answer coming (`busy`), itself or
    /// one of its threads.
    pub(super) fn stays(&self, c: &Conv, now: u64, busy: impl Fn(&str) -> bool) -> bool {
        let one = |c: &Conv| !self.stale(c, now) || busy(&c.key);
        one(c) || self.threads_of(&c.key).any(one)
    }

    /// Whether conversation `c` has an answer coming (`busy`), in itself or in a thread of its.
    fn busy_with(&self, c: &Conv, busy: &[String]) -> bool {
        busy.contains(&c.key) || self.threads_of(&c.key).any(|t| busy.contains(&t.key))
    }

    /// Closes the conversations that stayed their time, but those with an answer coming (`busy`). A conversation
    /// stays as long as one of its threads does.
    pub(super) fn close_stale(&mut self, now: u64, busy: &[String]) {
        let gone: Vec<String> = self
            .conversations
            .iter()
            .filter(|c| !self.stays(c, now, |k| busy.iter().any(|b| b == k)))
            .map(|c| c.key.clone())
            .collect();
        for key in gone {
            self.close(&key);
        }
    }

    /// Closes the threads whose answer is gone from the chat (the oldest messages go past its size): the answer
    /// was their only way in.
    pub(super) fn close_orphans(&mut self) {
        let gone: Vec<String> = self
            .conversations
            .iter()
            .filter(|t| {
                t.thread
                    && t.origin.as_ref().is_some_and(|(of, n)| {
                        !self
                            .posts
                            .iter()
                            .any(|p| p.n == *n && p.conversation.as_deref() == Some(of.as_str()))
                    })
            })
            .map(|t| t.key.clone())
            .collect();
        for key in gone {
            self.close(&key);
        }
    }

    /// Closes conversation `key` with its messages, and its threads with theirs.
    fn close(&mut self, key: &str) {
        let threads: Vec<String> = self.threads_of(key).map(|t| t.key.clone()).collect();
        for k in threads.iter().map(String::as_str).chain([key]) {
            self.conversations.retain(|c| c.key != k);
            self.posts.retain(|p| p.conversation.as_deref() != Some(k));
        }
    }

    /// Makes room for one more conversation, or thread (`thread`): closes the one left longest ago of those with
    /// no answer coming (`busy`).
    fn make_room(&mut self, busy: &[String], thread: bool) -> Result<(), String> {
        let max = if thread { MAX_THREADS } else { limits::MAX_CONVERSATIONS };
        while self.conversations.iter().filter(|c| c.thread == thread).count() >= max {
            let oldest = self
                .conversations
                .iter()
                .filter(|c| c.thread == thread && !self.busy_with(c, busy))
                // Left by its last word, in itself or in a thread of its.
                .min_by_key(|c| self.threads_of(&c.key).map(|t| t.last).chain([c.last]).max())
                .map(|c| c.key.clone())
                .ok_or("every conversation has an answer coming")?;
            self.close(&oldest);
        }
        Ok(())
    }

    /// Adds conversation `key`, with the profile and the model chosen for new ones.
    fn add(&mut self, key: String, title: String, agent: &str) -> &mut Conv {
        let (profile, model) = (self.profile.clone(), self.model.clone());
        self.conversations.push(Conv {
            key,
            title,
            agent: agent.to_owned(),
            model,
            profile,
            session: None,
            fork: None,
            origin: None,
            thread: false,
            read: 0,
            last: now_us(),
            missed: false,
            asking: false,
        });
        let at = self.conversations.len() - 1;
        &mut self.conversations[at]
    }
}

impl Conv {
    /// Whether the agent missed a question of it: one that goes `whole` makes up for those.
    fn took(&mut self, whole: bool) -> bool {
        let missed = self.missed;
        if whole {
            self.missed = false;
        }
        missed
    }
}

pub(in crate::backend::plugins) fn chat_changed(app: &AppHandle, id: &str) {
    let _ = app.emit(
        PLUGINS_EVENT,
        PluginEvent::Chat {
            plugin_id: id.to_owned(),
        },
    );
}

/// A new conversation of plugin `id`'s chat with `agent`, titled by `text`, the user's first message in it: its key.
pub(in crate::backend::plugins) fn start(
    app: &AppHandle,
    id: &str,
    generation: u64,
    text: &str,
    agent: &str,
) -> Result<String, String> {
    let busy = super::super::talk::busy_keys(app, id);
    change(app, id, generation, By::User, |chat, _| {
        let chat = chat.get()?;
        chat.close_stale(now_us(), &busy);
        chat.make_room(&busy, false)?;
        let key = chat.new_key();
        chat.add(key.clone(), title_of(text), agent);
        Ok(key)
    })
}

/// Puts a turn of conversation `key` of plugin `id`'s chat: the conversation made with `title` and `agent` when
/// there is none, `shown` as the user's message, and the agent's answer, empty, `waiting` for its place or
/// coming. Of a `draft`, the answer counts as seen: the user reads it above the field. A question that has a
/// `whole` makes up for those the agent missed.
#[allow(clippy::too_many_arguments)]
pub(in crate::backend::plugins) fn begin(
    app: &AppHandle,
    id: &str,
    generation: u64,
    key: &str,
    title: Option<String>,
    agent: &str,
    shown: Option<String>,
    waiting: bool,
    draft: bool,
    whole: bool,
    own: bool,
) -> Result<Begun, String> {
    let busy = super::super::talk::busy_keys(app, id);
    let begun = change(app, id, generation, By::User, |chat, _| {
        let chat = chat.get()?;
        // Its own conversation goes too when it stayed its days (it begins anew), but when the user wrote in it
        // (`own`): that is writing in it.
        let kept: Vec<String> = busy.iter().filter(|k| own || k.as_str() != key).cloned().collect();
        chat.close_stale(now_us(), &kept);
        // One the user wrote in and closed while the plugin ran is not made again, as a tab of its key.
        if chat.conv(key).is_none() && own {
            return Err(t(app, "Разговор закрыт".into(), "The conversation is closed".into()));
        }
        let made = chat.conv(key).is_none();
        if made {
            chat.make_room(&busy, false)?;
            chat.add(key.to_owned(), title.unwrap_or_else(|| title_of(key)), agent);
        }
        let missed = chat.turn_begins(key, whole);
        let now = now_us();
        let mut seen = None;
        if let Some(text) = shown {
            seen = Some(chat.push_in(Some(key), now, PostAuthor::User, None, vec![Piece::Text { text }]));
        }
        let n = chat.push_in(Some(key), now, PostAuthor::Agent, None, vec![]);
        let state = if waiting {
            AnswerState::Waiting
        } else {
            AnswerState::Going
        };
        if let Some(p) = chat.posts.iter_mut().find(|p| p.n == n) {
            p.answer = Some(Answer { state, at: None });
        }
        let c = chat.conv(key).ok_or("no conversation")?;
        c.last = now;
        if let Some(seen) = seen {
            c.read = c.read.max(seen);
        }
        if draft {
            c.read = c.read.max(n);
        }
        Ok(Begun {
            n,
            agent: c.agent.clone(),
            model: c.model.clone(),
            session: c.session.clone(),
            fork: c.fork.clone(),
            profile: c.profile.clone(),
            title: c.title.clone(),
            missed,
            made,
        })
    })?;
    chat_changed(app, id);
    changed(app);
    // Written, the chat may have been trimmed to its size, a thread with its answer: its turn, held, is
    // cancelled then (see `talk::stop`), and not asked.
    Ok(begun)
}

/// Conversation `key`, made for a turn that its closing cancelled meanwhile, goes again: closed is closed.
pub(in crate::backend::plugins) fn unmake(app: &AppHandle, id: &str, generation: u64, key: &str) {
    let _ = change(app, id, generation, By::User, |chat, _| {
        chat.get()?.close(key);
        Ok(())
    });
    chat_changed(app, id);
    changed(app);
}

/// An answer that waited for its place is coming.
pub(in crate::backend::plugins) fn going(app: &AppHandle, id: &str, generation: u64, n: u64) {
    let went = change(app, id, generation, By::User, |chat, _| {
        // Only one that still waits: the answer may have ended meanwhile.
        let answer = chat
            .get()?
            .posts
            .iter_mut()
            .find(|p| p.n == n)
            .and_then(|p| p.answer.as_mut());
        if let Some(a) = answer.filter(|a| a.state == AnswerState::Waiting) {
            a.state = AnswerState::Going;
        }
        Ok(())
    });
    // Its chat open shows it coming, not waiting, whatever was written: what comes of it only adds to its text.
    if went.is_ok() {
        chat_changed(app, id);
    }
}

/// Answer `n` of conversation `key` ended as `state` with `text`; at `at` in the agent's session `session`, which
/// the conversation goes on with from now on, when there is one; `missed` when the agent did not get its
/// question. An answer with no text and no reason to stay (it failed before it began) goes.
#[allow(clippy::too_many_arguments)]
pub(in crate::backend::plugins) fn finish(
    app: &AppHandle,
    id: &str,
    generation: u64,
    key: &str,
    n: u64,
    text: String,
    state: AnswerState,
    at: Option<String>,
    session: Option<String>,
    missed: bool,
) -> Result<(), String> {
    change(app, id, generation, By::User, |chat, _| {
        let chat = chat.get()?;
        let empty = text.trim().is_empty();
        if empty && state == AnswerState::Lost {
            chat.posts.retain(|p| p.n != n);
        } else if let Some(p) = chat.posts.iter_mut().find(|p| p.n == n) {
            p.pieces = match empty {
                true => vec![],
                false => vec![Piece::Text { text }],
            };
            p.answer = Some(Answer { state, at });
        }
        if missed {
            chat.miss(key);
        }
        if let Some(c) = chat.conv(key) {
            c.asking = false;
            if let Some(session) = session {
                c.session = Some(session);
                c.fork = None;
            }
            c.last = now_us();
        }
        Ok(())
    })?;
    chat_changed(app, id);
    changed(app);
    Ok(())
}

/// Closes the conversations of plugin `id`'s chat that stayed their days, but those with an answer coming; the
/// page and the sidebar learn of those that went.
pub(in crate::backend::plugins) fn sweep(app: &AppHandle, id: &str, generation: u64) {
    let busy = super::super::talk::busy_keys(app, id);
    let closed = change(app, id, generation, By::User, |chat, _| {
        let chat = chat.get()?;
        let before = chat.conversations.len();
        chat.close_stale(now_us(), &busy);
        Ok(chat.conversations.len() != before)
    });
    if closed == Ok(true) {
        chat_changed(app, id);
        changed(app);
    }
}

/// The agent did not get a question of conversation `key`: it was refused before it was put.
pub(in crate::backend::plugins) fn missed(app: &AppHandle, id: &str, generation: u64, key: &str) {
    let _ = change(app, id, generation, By::User, |chat, _| {
        chat.get()?.miss(key);
        Ok(())
    });
}

/// Mostik's line `text` in conversation `key`: what became of an answer.
pub(in crate::backend::plugins) fn say(app: &AppHandle, id: &str, generation: u64, key: &str, text: &str) {
    let text = mostik_plugin_api::cleaned(text, false, limits::MAX_NOTICE);
    let done = change(app, id, generation, By::User, |chat, _| {
        let chat = chat.get()?;
        if chat.conv(key).is_none() {
            return Ok(());
        }
        chat.push_in(
            Some(key),
            now_us(),
            PostAuthor::Mostik,
            None,
            vec![Piece::Text { text }],
        );
        Ok(())
    });
    if done.is_ok() {
        chat_changed(app, id);
        changed(app);
    }
}

/// The user stops the answer coming in a conversation of a plugin's chat.
#[tauri::command]
pub async fn plugin_chat_stop(
    app: AppHandle,
    args: Args<cmd::PluginChatStop>,
) -> Result<Out<cmd::PluginChatStop>, String> {
    let ConversationArgs { id, conversation } = args;
    with_chat(&app, &id)?;
    super::super::talk::stop(&app, &id, &conversation);
    shown_now(&app, &id)
}

/// The user closes a conversation: it goes from Mostik with its messages; the agent keeps its session.
#[tauri::command]
pub async fn plugin_chat_close(
    app: AppHandle,
    args: Args<cmd::PluginChatClose>,
) -> Result<Out<cmd::PluginChatClose>, String> {
    let ConversationArgs { id, conversation } = args;
    with_chat(&app, &id)?;
    let generation = ours(&app).ok_or("plugins do not run until Mostik knows your account")?;
    super::super::talk::stop(&app, &id, &conversation);
    // Its threads go with it, and so do the answers coming in them.
    let mut threads = vec![];
    change(&app, &id, generation, By::User, |chat, _| {
        let chat = chat.get()?;
        threads = chat.threads_of(&conversation).map(|t| t.key.clone()).collect();
        chat.close(&conversation);
        Ok(())
    })?;
    for thread in &threads {
        super::super::talk::stop(&app, &id, thread);
    }
    changed(&app);
    shown_now(&app, &id)
}

/// The user sets the model of a conversation, for its next answers.
#[tauri::command]
pub async fn plugin_chat_model(
    app: AppHandle,
    args: Args<cmd::PluginChatModel>,
) -> Result<Out<cmd::PluginChatModel>, String> {
    let ModelArgs {
        id,
        conversation,
        model,
    } = args;
    with_chat(&app, &id)?;
    if model
        .as_deref()
        .is_some_and(|m| !mostik_plugin_api::runner::agent_id_ok(m))
    {
        return Err("bad model".into());
    }
    let generation = ours(&app).ok_or("plugins do not run until Mostik knows your account")?;
    change(&app, &id, generation, By::User, |chat, _| {
        let c = chat.get()?.conv(&conversation).ok_or("no such conversation")?;
        c.model = model;
        Ok(())
    })?;
    shown_now(&app, &id)
}

/// The user goes on from answer `n` of a conversation in a new one, next to it: the agent remembers what came
/// up to that answer, and nothing after. The new conversation's key.
#[tauri::command]
pub async fn plugin_chat_fork(
    app: AppHandle,
    args: Args<cmd::PluginChatFork>,
) -> Result<Out<cmd::PluginChatFork>, String> {
    let ForkArgs {
        id,
        conversation,
        n,
        thread,
    } = args;
    let plugin = with_chat(&app, &id)?;
    if !plugin.agents {
        return Err("the plugin asks no agents".into());
    }
    let generation = ours(&app).ok_or("plugins do not run until Mostik knows your account")?;
    let busy = super::super::talk::busy_keys(&app, &id);
    let cannot = match thread {
        true => t(
            &app,
            "У этого ответа треда быть не может".into(),
            "This answer cannot have a thread".into(),
        ),
        false => t(
            &app,
            "От этого ответа ответвиться нельзя".into(),
            "This answer cannot be branched from".into(),
        ),
    };
    let key = change(&app, &id, generation, By::User, |chat, _| {
        let chat = chat.get()?;
        // Not a thread that stayed its time: it is not shown, and a new one begins in its place.
        chat.close_stale(now_us(), &busy);
        // Its thread, when it has one already.
        let origin = Some((conversation.clone(), n));
        if thread && let Some(had) = chat.conversations.iter().find(|c| c.thread && c.origin == origin) {
            return Ok(had.key.clone());
        }
        let (from, quote) = {
            let post = chat
                .posts
                .iter()
                .find(|p| p.n == n && p.conversation.as_deref() == Some(conversation.as_str()))
                .filter(|p| p.author == PostAuthor::Agent)
                .ok_or(cannot.clone())?;
            let at = post.answer.as_ref().and_then(|a| a.at.clone()).ok_or(cannot.clone())?;
            (at, post.text())
        };
        let source = chat.conv(&conversation).ok_or(cannot.clone())?.clone();
        // One level: a thread's answers have none.
        if source.thread {
            return Err(cannot.clone());
        }
        let session = source.session.clone().ok_or(cannot.clone())?;
        // Next to the one it comes from, which stays.
        let keep: Vec<String> = busy.iter().cloned().chain([conversation.clone()]).collect();
        chat.make_room(&keep, thread)?;
        let key = chat.new_key();
        let title: String = format!("↳ {}", source.title.trim_start_matches("↳ "))
            .chars()
            .take(limits::MAX_TITLE)
            .collect();
        let c = chat.add(key.clone(), title, &source.agent);
        c.model = source.model.clone();
        // Its session begins as one of the source's profile.
        c.profile = source.profile.clone();
        c.fork = Some(Fork {
            session,
            at: Some(from),
        });
        c.origin = origin;
        c.thread = thread;
        // A thread shows the answer it goes on from by itself.
        if thread {
            return Ok(key);
        }
        let added = chat.conversations.pop().ok_or("no conversation")?;
        let at = chat
            .conversations
            .iter()
            .position(|c| c.key == conversation)
            .map_or(chat.conversations.len(), |i| i + 1);
        chat.conversations.insert(at, added);
        // Its first line: the answer it goes on from.
        let quote: String = quote.chars().take(300).collect();
        let line = format!("↳ {}", quote.trim());
        let n = chat.push_in(
            Some(&key),
            now_us(),
            PostAuthor::Mostik,
            None,
            vec![Piece::Text { text: line }],
        );
        if let Some(c) = chat.conv(&key) {
            c.read = n;
        }
        Ok(key)
    })?;
    chat_changed(&app, &id);
    changed(&app);
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(n: usize) -> ChatFile {
        let mut chat = ChatFile::default();
        for i in 0..n {
            let key = chat.new_key();
            // Written in now, the first longest ago: none has stayed its days.
            chat.add(key.clone(), format!("t{i}"), "claude").last = now_us() + i as u64;
            chat.push_in(Some(&key), 1, PostAuthor::User, None, vec![]);
        }
        chat
    }

    #[test]
    fn the_conversation_left_longest_ago_makes_room() {
        let mut chat = with(limits::MAX_CONVERSATIONS);
        let first = chat.conversations[0].key.clone();
        let second = chat.conversations[1].key.clone();
        // The first has an answer coming: the next one goes.
        chat.make_room(std::slice::from_ref(&first), false).unwrap();
        assert!(chat.conversations.iter().any(|c| c.key == first));
        assert!(!chat.conversations.iter().any(|c| c.key == second));
        assert!(
            !chat
                .posts
                .iter()
                .any(|p| p.conversation.as_deref() == Some(second.as_str()))
        );
        // When each has an answer coming, none goes.
        chat.add(chat.new_key(), "x".into(), "claude");
        let busy: Vec<String> = chat.conversations.iter().map(|c| c.key.clone()).collect();
        assert!(chat.make_room(&busy, false).is_err());
    }

    #[test]
    fn a_thread_is_of_its_answer_and_goes_with_its_conversation() {
        const DAY: u64 = 86_400 * 1_000_000;
        let mut chat = with(limits::MAX_CONVERSATIONS - 1);
        let parent = chat.conversations[0].key.clone();
        let thread = chat.new_key();
        let t = chat.add(thread.clone(), "↳ t0".into(), "claude");
        t.thread = true;
        t.origin = Some((parent.clone(), 1));
        t.last = now_us() + 100;
        chat.push_in(Some(&thread), 2, PostAuthor::User, None, vec![]);
        // Not a tab: one more tab closes none.
        assert!(chat.make_room(&[], false).is_ok());
        assert_eq!(chat.conversations.len(), limits::MAX_CONVERSATIONS);
        // A conversation stays while its thread does; they go together.
        let now = now_us() + 30 * DAY;
        chat.conv(&thread).unwrap().last = now - DAY;
        chat.close_stale(now, &[]);
        assert!(chat.conv(&parent).is_some() && chat.conv(&thread).is_some());
        // With an answer coming in its thread, another one makes room, though it was left longest ago.
        let busy = [thread.clone()];
        chat.conversations.retain(|c| c.key == parent || c.key == thread);
        chat.conv(&parent).unwrap().last = 0;
        for _ in 1..limits::MAX_CONVERSATIONS {
            chat.add(chat.new_key(), "x".into(), "claude");
        }
        assert!(chat.make_room(&busy, false).is_ok());
        assert!(chat.conv(&parent).is_some());
        // Its answer gone from the chat, it goes too: nothing leads to it.
        let other = chat.new_key();
        let o = chat.add(other.clone(), "↳ t1".into(), "claude");
        o.thread = true;
        o.origin = Some((parent.clone(), 999));
        chat.close_orphans();
        assert!(chat.conv(&other).is_none());
        chat.close(&parent);
        assert!(chat.conv(&thread).is_none());
        assert!(
            !chat
                .posts
                .iter()
                .any(|p| p.conversation.as_deref() == Some(thread.as_str()))
        );
    }

    #[test]
    fn a_missed_question_is_made_up_by_the_next_whole_one() {
        let mut chat = with(2);
        let key = chat.conversations[0].key.clone();
        chat.miss(&key);
        chat.miss("gone");
        assert!(!chat.conversations[1].missed);
        let c = chat.conv(&key).unwrap();
        // One of the chat's own field, with no whole, does not make up for it.
        assert!(c.took(false));
        assert!(c.took(true));
        assert!(!c.took(true));
        // An answer that was coming when Mostik ended: its question was missed.
        let other = chat.conversations[1].key.clone();
        let n = chat.push_in(Some(&other), 2, PostAuthor::Agent, None, vec![]);
        let answer = |chat: &mut ChatFile| chat.posts.iter_mut().find(|p| p.n == n).unwrap().answer.clone();
        chat.posts.iter_mut().find(|p| p.n == n).unwrap().answer = Some(Answer {
            state: AnswerState::Going,
            at: None,
        });
        chat.lose_left(&key);
        assert_eq!(answer(&mut chat).unwrap().state, AnswerState::Going);
        chat.lose_left(&other);
        assert_eq!(answer(&mut chat).unwrap().state, AnswerState::Lost);
        assert!(chat.conv(&other).unwrap().missed);
        // A turn that began and did not end, its answer trimmed of the chat: missed all the same.
        let ends = |chat: &mut ChatFile| chat.conv(&key).unwrap().asking = false;
        assert!(!chat.turn_begins(&key, true));
        assert!(chat.turn_begins(&key, false));
        ends(&mut chat);
        assert!(chat.turn_begins(&key, true));
        ends(&mut chat);
        assert!(!chat.turn_begins(&key, true));
    }

    #[test]
    fn a_conversation_closes_when_it_stayed_its_days() {
        const DAY: u64 = 86_400 * 1_000_000;
        let mut chat = with(3);
        let now = 30 * DAY;
        chat.conversations[0].last = now - 8 * DAY;
        chat.conversations[1].last = now - 2 * DAY;
        chat.conversations[2].last = now - 9 * DAY;
        assert_eq!(chat.keep_days(), 7);
        // The third has an answer coming: it stays.
        let busy = vec![chat.conversations[2].key.clone()];
        chat.close_stale(now, &busy);
        let left: Vec<u64> = chat.conversations.iter().map(|c| c.last / DAY).collect();
        assert_eq!(left, [28, 21]);
        // A day: the one of two days goes too; days the user could not choose count as the default.
        chat.keep = Some(1);
        chat.close_stale(now, &[]);
        assert!(chat.conversations.is_empty());
        chat.keep = Some(5);
        assert_eq!(chat.keep_days(), 7);
    }

    #[test]
    fn keys_are_new_and_titles_short() {
        let chat = with(3);
        let keys: std::collections::BTreeSet<&String> = chat.conversations.iter().map(|c| &c.key).collect();
        assert_eq!(keys.len(), 3);
        assert!(keys.iter().all(|k| mostik_plugin_api::key_ok(k)));
        assert_eq!(title_of("\n  Как настроить nginx?\nподробно"), "Как настроить nginx?");
        let long = title_of(&"слово ".repeat(20));
        assert!(long.ends_with('…') && long.chars().count() <= TITLE, "{long}");
    }

    #[test]
    fn each_conversation_keeps_its_last_messages() {
        let mut chat = with(2);
        let (a, b) = (chat.conversations[0].key.clone(), chat.conversations[1].key.clone());
        for _ in 0..limits::MAX_CHAT_KEPT + 3 {
            chat.push_in(Some(&a), 1, PostAuthor::User, None, vec![]);
        }
        let of = |k: &str| {
            chat.posts
                .iter()
                .filter(|p| p.conversation.as_deref() == Some(k))
                .count()
        };
        assert_eq!((of(&a), of(&b)), (limits::MAX_CHAT_KEPT, 1));
    }

    #[test]
    fn unread_is_of_each_conversation() {
        let mut chat = with(2);
        let a = chat.conversations[0].key.clone();
        let n = chat.push_in(Some(&a), 1, PostAuthor::Agent, None, vec![]);
        assert_eq!(chat.meta().unread, 1);
        chat.conv(&a).unwrap().read = n;
        assert_eq!(chat.meta().unread, 0);
        // The chat's own messages by the chat's mark.
        chat.push(1, PostAuthor::Plugin, None, vec![]);
        assert_eq!(chat.meta().unread, 1);
    }
}
