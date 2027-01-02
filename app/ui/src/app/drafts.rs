//! One store of what is written and not sent yet, for every message field: the composer of a
//! chat, the reply field of a thread and the editor of a message. Each field shows only its own
//! draft, by its key: it fills itself from the store when its key changes and writes back while
//! the user types, so closing a thread or an editor, opening another one or going to another
//! chat loses nothing, as in Slack. Text, the reply bar and send options are kept
//! between runs, along with failed text sends. Edits and attached files are kept in memory by
//! place as well (`Ctx::pending_files`).

use std::collections::{HashMap, VecDeque};

use leptos::prelude::*;
use mostik_core::{ChatId, Snapshot, Timestamp, UserId};
use mostik_ipc::cmd::{SendOptions, TextSend};
use serde::{Deserialize, Serialize};

use crate::ops::{Outgoing, Picks, ReplyTarget};
use crate::storage;

use super::state::Ctx;

/// The field a draft belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DraftKey {
    /// The composer of a chat.
    Chat(ChatId),
    /// The reply field of the thread of message `parent` of a chat.
    Thread(ChatId, Timestamp),
    /// The editor of message `ts` of a chat, a thread reply's too.
    Edit(ChatId, Timestamp),
}

impl DraftKey {
    /// The key of the composer of `chat`, or of the reply field of its thread `thread`.
    pub fn field(chat: ChatId, thread: Option<Timestamp>) -> Self {
        match thread {
            Some(parent) => Self::Thread(chat, parent),
            None => Self::Chat(chat),
        }
    }

    pub fn chat(&self) -> &ChatId {
        match self {
            Self::Chat(chat) | Self::Thread(chat, _) | Self::Edit(chat, _) => chat,
        }
    }

    /// An edit lives while the app runs; the rest is kept between runs.
    fn kept(&self) -> bool {
        !matches!(self, Self::Edit(..))
    }
}

/// What a field has not sent yet.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub text: String,
    /// Where the caret was: an editor built again puts it back there.
    #[serde(skip)]
    pub caret: Option<u32>,
    /// The message the field replies to: the bar above it. Never for an edit.
    pub reply: Option<ReplyTarget>,
    #[serde(default, skip_serializing_if = "default_options")]
    pub options: SendOptions,
    /// Reuse a failed text's payload ids while the draft has that very text ([`Draft::same_retry`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<TextRetry>,
    /// Whom its `@Name` mentions are of.
    #[serde(default, skip_serializing_if = "Picks::is_empty")]
    pub picked: Picks,
    /// This draft has gone to be scheduled and Telemost may have it: the payload id it went with,
    /// looked for before it is scheduled again or sent, until the field is cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_retry: Option<TextSend>,
    /// The earliest time an attempt with [`Self::schedule_retry`] was for: once it has gone by, an
    /// attempt not in the list may have been sent already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_at: Option<Timestamp>,
    /// What went to be scheduled with [`Self::schedule_retry`], while the draft is another by the
    /// user's hand: what Telemost may have is not what the field has now (#177).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_was: Option<Wanted>,
}

/// What of a draft makes the message scheduled from it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wanted {
    /// With the ids of the people the user picked for its mentions.
    text: String,
    /// The message replied to and the fragment of it.
    reply: Option<(Timestamp, Option<String>)>,
    silent: bool,
    important: bool,
}

/// The original wire text of each unconfirmed part, including mention ids and code fences.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextRetry {
    #[serde(flatten)]
    pub send: TextSend,
    #[serde(default)]
    pub parts: VecDeque<String>,
    /// The user has typed since: what the draft was before, for the text typed back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Unedited>,
}

/// The text a [`TextRetry`] is of, and whether it goes on from a part that went.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unedited {
    text: String,
    #[serde(default, skip_serializing_if = "Picks::is_empty")]
    picked: Picks,
    follows: bool,
}

fn default_options(options: &SendOptions) -> bool {
    *options == SendOptions::default()
}

/// What `text` says with the people `picked` for it, without the spaces around it.
fn said(text: &str, picked: &Picks) -> String {
    let picked = picked.iter().map(|(name, user)| (name.clone(), user.0.clone()));
    mostik_core::markup::names_to_ids(text.trim(), &picked.collect::<Vec<_>>())
}

impl Draft {
    pub fn blocks_stickers(&self) -> bool {
        self.options.silent || self.options.important
    }

    fn wanted(&self) -> Wanted {
        Wanted {
            text: said(&self.text, &self.picked),
            reply: self.reply.as_ref().map(|r| (r.msg.ts, r.quote.clone())),
            silent: self.options.silent,
            important: self.options.important,
        }
    }

    /// The user changes the draft with `change`. An attempt to schedule it stays: Telemost may have it whatever
    /// becomes of the field, and the draft changed back is the one that went.
    fn change(&mut self, change: impl FnOnce(&mut Self)) {
        if self.schedule_retry.is_none() {
            return change(self);
        }
        let went = self.schedule_was.take().unwrap_or_else(|| self.wanted());
        change(self);
        self.schedule_was = Some(went).filter(|went| self.schedule_retry.is_some() && *went != self.wanted());
    }

    fn edited(&mut self) {
        self.retry = None;
        self.options.follows = false;
    }

    /// The attempt to schedule the draft is looked for no more.
    pub fn forget_attempt(&mut self) {
        self.schedule_retry = None;
        self.schedule_at = None;
        self.schedule_was = None;
    }

    /// The user types `text`. A field cleared begins anew.
    fn retype(&mut self, text: &str) {
        if text.trim().is_empty() {
            self.edited();
            self.forget_attempt();
        }
        self.reword(|d| text.clone_into(&mut d.text));
    }

    /// The user changes the text, or whom its names mean, with `change`. Another text is another message, but the
    /// failed one typed back is itself again: it may have come, and under a new id would come twice (#145). So it is
    /// with other spaces around it, which do not go.
    fn reword(&mut self, change: impl FnOnce(&mut Self)) {
        let before = self.retry.as_mut().map(|retry| {
            retry.before.take().unwrap_or_else(|| Unedited {
                text: self.text.clone(),
                picked: self.picked.clone(),
                follows: self.options.follows,
            })
        });
        change(self);
        let same = |was: &Unedited| said(&was.text, &was.picked) == said(&self.text, &self.picked);
        self.options.follows = before.as_ref().is_some_and(|was| was.follows && same(was));
        let before = before.filter(|was| !same(was));
        if let Some(retry) = &mut self.retry {
            retry.before = before;
        }
    }

    /// The failed send this draft still is, to go under the same ids.
    pub fn same_retry(&self) -> Option<&TextRetry> {
        self.retry.as_ref().filter(|r| r.before.is_none())
    }

    /// Nothing in it at all. Spaces are kept: the field shows what its draft has.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.reply.is_none() && default_options(&self.options)
    }

    /// Text to show in "Drafts".
    pub fn has_text(&self) -> bool {
        !self.text.trim().is_empty()
    }
}

pub type Drafts = HashMap<DraftKey, Draft>;

/// Files without text leave the reply bar for the next text.
pub fn take_for_send(drafts: &mut Drafts, key: &DraftKey) -> Draft {
    let mut sent = drafts.remove(key).unwrap_or_default();
    if !sent.has_text()
        && let Some(reply) = sent.reply.take()
    {
        drafts.insert(
            key.clone(),
            Draft {
                reply: Some(reply),
                ..Draft::default()
            },
        );
    }
    sent
}

/// The draft of field `key`, empty if there is none.
pub fn get(c: Ctx, key: &DraftKey) -> Draft {
    c.drafts.with_untracked(|d| d.get(key).cloned().unwrap_or_default())
}

/// Writes the text of field `key` and where the caret is; an empty draft goes.
pub fn set_text(c: Ctx, key: &DraftKey, text: &str, caret: Option<u32>) {
    // No draft is the same as an empty one, but for an editor.
    let same = c.drafts.with_untracked(|d| {
        d.get(key)
            .map_or(text.is_empty() && !matches!(key, DraftKey::Edit(..)), |d| {
                d.text == text && d.caret == caret
            })
    });
    if !same {
        update(c, key, |d| {
            if d.text != text {
                d.change(|d| d.retype(text));
            }
            d.caret = caret;
        });
    }
}

/// `user` was picked from the suggestions for field `key`, which has `@name` in its text now.
pub fn pick(c: Ctx, key: &DraftKey, name: String, user: UserId) {
    update(c, key, |d| {
        d.change(|d| d.reword(|d| _ = d.picked.insert(name, user)));
    });
}

/// The names in the editor of field `key`, whose draft there is, mean `picked`.
pub fn set_picked(c: Ctx, key: &DraftKey, picked: &Picks) {
    if c.drafts
        .with_untracked(|d| d.get(key).is_some_and(|d| d.picked != *picked))
    {
        update(c, key, |d| d.picked.clone_from(picked));
    }
}

/// Everyone was picked for field `key`: its `@all` is no longer a person called so.
pub fn pick_everyone(c: Ctx, key: &DraftKey) {
    let is_all = |name: &String| name.eq_ignore_ascii_case(mostik_core::markup::MENTION_ALL);
    if c.drafts
        .with_untracked(|d| d.get(key).is_some_and(|d| d.picked.keys().any(is_all)))
    {
        update(c, key, |d| {
            d.change(|d| d.reword(|d| d.picked.retain(|name, _| !is_all(name))));
        });
    }
}

/// A sticker consumes the reply, leaving even an unconfirmed text's payload ids intact.
pub fn take_sticker_reply(c: Ctx, key: &DraftKey) -> Option<ReplyTarget> {
    let mut reply = None;
    if c.drafts
        .with_untracked(|all| all.get(key).is_some_and(|d| d.reply.is_some()))
    {
        update(c, key, |d| d.change(|d| reply = d.reply.take()));
    }
    reply
}

/// Starts or ends the reply of field `key`.
pub fn set_reply(c: Ctx, key: &DraftKey, reply: Option<ReplyTarget>) {
    if c.drafts
        .with_untracked(|d| d.get(key).and_then(|d| d.reply.as_ref()) != reply.as_ref())
    {
        update(c, key, |d| {
            d.change(|d| {
                d.edited();
                d.reply = reply;
            });
        });
    }
}

/// The switches belong to this field, including while its composer is unmounted. A failed text is the same
/// message with other switches: it may have come, and keeps its ids (#145).
pub fn change_options(c: Ctx, key: &DraftKey, change: impl FnOnce(&mut SendOptions)) {
    update(c, key, |d| d.change(|d| change(&mut d.options)));
}

/// Esc: ends the reply of the field in focus; with the focus outside both fields, of the open
/// chat's composer, or else of the field of the thread shown. Returns whether there was one.
pub fn cancel_reply(c: Ctx) -> bool {
    let chat = c.current.get_untracked();
    let thread = crate::ops::visible_thread(c).map(|t| DraftKey::Thread(chat.clone(), t));
    let field = document()
        .active_element()
        .and_then(|a| a.closest(".composer-wrap").ok().flatten())
        .map(|wrap| wrap.class_list().contains("in-thread"));
    let keys: Vec<DraftKey> = match field {
        Some(true) => thread.into_iter().collect(),
        Some(false) => vec![DraftKey::Chat(chat)],
        None => std::iter::once(DraftKey::Chat(chat)).chain(thread).collect(),
    };
    let Some(key) = keys
        .into_iter()
        .find(|k| c.drafts.with_untracked(|d| d.get(k).is_some_and(|d| d.reply.is_some())))
    else {
        return false;
    };
    set_reply(c, &key, None);
    true
}

/// Changes the draft of field `key`, dropping it when nothing is left. An editor keeps an empty
/// one: the text emptied on purpose, not the message's own.
fn update(c: Ctx, key: &DraftKey, change: impl FnOnce(&mut Draft)) {
    c.drafts.update(|all| {
        let draft = all.entry(key.clone()).or_default();
        change(draft);
        if draft.is_empty() && !matches!(key, DraftKey::Edit(..)) {
            all.remove(key);
        }
    });
}

/// Puts `draft` into field `key` in place of what it has.
pub fn put(c: Ctx, key: &DraftKey, draft: Draft) {
    c.drafts.update(|d| {
        d.insert(key.clone(), draft);
    });
}

/// Puts a failed text into field `key`; its payload id.
#[cfg(test)]
pub(crate) fn put_failed(c: Ctx, key: &DraftKey) -> String {
    let (id, part) = ("s1".to_owned(), 0);
    let send = TextSend { id, part };
    let payload = send.payload(0);
    let draft = Draft {
        text: "hello".into(),
        retry: Some(TextRetry {
            send,
            parts: ["hello".to_owned()].into(),
            before: None,
        }),
        ..Draft::default()
    };
    put(c, key, draft);
    payload
}

/// Drops the draft of field `key`.
pub fn drop_draft(c: Ctx, key: &DraftKey) {
    if c.drafts.with_untracked(|d| d.contains_key(key)) {
        c.drafts.update(|d| {
            d.remove(key);
        });
    }
}

/// The edit of field `key` was saved with the text `sent`: its draft goes, unless the user has typed on since.
pub fn edit_saved(c: Ctx, key: &DraftKey, sent: &str) {
    if c.drafts
        .with_untracked(|d| d.get(key).is_some_and(|d| d.text.trim() == sent.trim()))
    {
        drop_draft(c, key);
    }
}

/// The user left chat `chat`: its drafts go.
pub fn forget_chat(c: Ctx, chat: &ChatId) {
    forget_chats(c, |id| id == chat);
}

pub fn forget_chats(c: Ctx, gone: impl Fn(&ChatId) -> bool) {
    if c.drafts.with_untracked(|d| d.keys().any(|k| gone(k.chat()))) {
        c.drafts.update(|d| d.retain(|k, _| !gone(k.chat())));
    }
    crate::ops::forget_outgoing(c, |id, _| gone(id));
}

/// Message `ts` of chat `chat` was deleted: the reply field of its thread and its editor go, and
/// so does a reply to it.
pub fn forget_message(c: Ctx, chat: &ChatId, ts: Timestamp) {
    crate::ops::forget_outgoing(c, |id, thread| id == chat && thread == Some(ts));
    let gone = |k: &DraftKey, d: &Draft| {
        matches!(k, DraftKey::Thread(ch, t) | DraftKey::Edit(ch, t) if ch == chat && *t == ts)
            || d.reply
                .as_ref()
                .is_some_and(|r| &r.msg.chat_id == chat && r.msg.ts == ts)
    };
    if c.drafts.with_untracked(|d| d.iter().any(|(k, v)| gone(k, v))) {
        c.drafts.update(|d| {
            d.retain(|k, _| !matches!(k, DraftKey::Thread(ch, t) | DraftKey::Edit(ch, t) if ch == chat && *t == ts));
            for v in d.values_mut() {
                if v.reply
                    .as_ref()
                    .is_some_and(|r| &r.msg.chat_id == chat && r.msg.ts == ts)
                {
                    v.change(|v| {
                        v.edited();
                        v.reply = None;
                    });
                }
            }
            d.retain(|_, v| !v.is_empty());
        });
    }
}

/// The sidebar counts only entries for which Drafts can show a destination.
pub fn listed(s: &Snapshot, drafts: &Drafts, outbox: &[Outgoing]) -> usize {
    let written = drafts
        .iter()
        .filter(|(k, v)| !matches!(k, DraftKey::Edit(..)) && v.has_text() && s.chat(k.chat()).is_some())
        .count();
    written
        + outbox
            .iter()
            .filter(|m| m.failed.is_some() && s.chat(&m.chat).is_some())
            .count()
}

/// Whether chat `chat` has unsent text, in its composer or in one of its threads: the pencil in
/// the sidebar.
pub fn chat_has_text(d: &Drafts, chat: &ChatId) -> bool {
    d.iter()
        .any(|(k, v)| matches!(k, DraftKey::Chat(ch) | DraftKey::Thread(ch, _) if ch == chat) && v.has_text())
}

const DRAFTS_KEY: &str = "mostik.drafts";

/// The edits not saved of a page that loads again by itself, taken out as it has ([`save_edits`]).
const EDITS_KEY: &str = "mostik.edits";

// Separate from the editable field: any number of failed texts can belong to one chat.
// File sends need the backend's attachment permissions and are never saved here.
const OUTBOX_KEY: &str = "mostik.unsent_texts";

pub fn load_outbox() -> Vec<Outgoing> {
    let mut list = storage::load::<Vec<Outgoing>>(OUTBOX_KEY).unwrap_or_default();
    for message in &mut list {
        message.recover();
    }
    list
}

pub fn save_outbox(list: &[Outgoing]) {
    storage::save(OUTBOX_KEY, list);
}

/// Keeps the edits of `d` for the page about to load again: the user has not closed Mostik.
pub fn save_edits(d: &Drafts) {
    let list: Vec<_> = d.iter().filter(|(k, _)| !k.kept()).collect();
    if !list.is_empty() {
        storage::save(EDITS_KEY, &list);
    }
}

/// The drafts kept on this device, with the edits of the page before this one, if it loaded again by itself.
pub fn load() -> Drafts {
    let edits = storage::load::<Vec<(DraftKey, Draft)>>(EDITS_KEY).unwrap_or_default();
    if !edits.is_empty() {
        storage::remove(EDITS_KEY);
    }
    let mut drafts = load_kept();
    drafts.extend(edits);
    drafts
}

/// The drafts kept between runs. Earlier versions kept only the text of chats, as
/// `[[chat, text]]`: those are read too.
fn load_kept() -> Drafts {
    if let Some(list) = storage::load::<Vec<(DraftKey, Draft)>>(DRAFTS_KEY) {
        return list
            .into_iter()
            .filter(|(k, _)| k.kept())
            .filter(|(_, d)| !d.is_empty())
            .collect();
    }
    storage::load::<Vec<(ChatId, String)>>(DRAFTS_KEY)
        .unwrap_or_default()
        .into_iter()
        .map(|(chat, text)| {
            (
                DraftKey::Chat(chat),
                Draft {
                    text,
                    ..Draft::default()
                },
            )
        })
        .filter(|(_, d)| !d.is_empty())
        .collect()
}

/// Keep the draft and its send options, without the transient caret position.
pub fn save(d: &Drafts) {
    let list: Vec<_> = d.iter().filter(|(k, v)| k.kept() && !v.is_empty()).collect();
    storage::save(DRAFTS_KEY, &list);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An edit saved takes its draft with it, but not what was typed while it was on its way, even emptied.
    #[test]
    fn an_edit_saved_keeps_what_was_typed_since() {
        let c = crate::ops::test_ctx();
        let key = DraftKey::Edit(ChatId("c".into()), 5);
        let text = || c.drafts.with_untracked(|d| d.get(&key).map(|d| d.text.clone()));
        for newer in ["C", ""] {
            set_text(c, &key, newer, None);
            edit_saved(c, &key, "B");
            assert_eq!(text().as_deref(), Some(newer));
        }
        set_text(c, &key, "B ", None);
        edit_saved(c, &key, "B");
        assert_eq!(text(), None);
        // Cancelled meanwhile.
        edit_saved(c, &key, "B");
        assert_eq!(text(), None);
    }

    /// An edit not saved outlives a page that loads again as the session expires, once; not a restart.
    #[test]
    fn an_edit_outlives_the_page_loading_again_once() {
        storage::forget_account();
        let c = crate::ops::test_ctx();
        let (chat, edit) = (
            DraftKey::Chat(ChatId("c".into())),
            DraftKey::Edit(ChatId("c".into()), 5),
        );
        set_text(c, &chat, "draft", None);
        set_text(c, &edit, "", None);
        c.drafts.with_untracked(save);
        assert_eq!(load().len(), 1);
        c.drafts.with_untracked(save_edits);
        let loaded = load();
        // Emptied on purpose is an edit too.
        assert_eq!(
            (loaded.len(), loaded.get(&edit).map(|d| d.text.as_str())),
            (2, Some(""))
        );
        assert!(!load().contains_key(&edit));
        storage::forget_account();
    }

    #[test]
    fn taking_a_draft_clears_only_its_place_and_accepts_the_next_text() {
        let chat = ChatId("c".into());
        let here = DraftKey::field(chat.clone(), None);
        let thread = DraftKey::field(chat, Some(7));
        let other = DraftKey::field(ChatId("other".into()), None);
        let draft = Draft {
            text: "same".into(),
            ..Draft::default()
        };
        let mut drafts = Drafts::from([
            (here.clone(), draft.clone()),
            (thread.clone(), draft.clone()),
            (other.clone(), draft.clone()),
        ]);
        assert_eq!(take_for_send(&mut drafts, &here), draft);
        assert!(!drafts.contains_key(&here));
        assert!(take_for_send(&mut drafts, &here).is_empty());
        drafts.insert(here.clone(), draft.clone());
        assert_eq!(take_for_send(&mut drafts, &here), draft);
        assert_eq!(drafts[&thread], draft);
        assert_eq!(drafts[&other], draft);
    }

    #[test]
    fn only_a_text_uses_the_reply_bar() {
        let msg = mostik_core::mock::demo(1_794_300_000_000_000).messages.remove(0);
        let key = DraftKey::field(msg.chat_id.clone(), msg.thread_parent);
        let reply = Some(ReplyTarget { msg, quote: None });
        let mut drafts = Drafts::from([(
            key.clone(),
            Draft {
                text: " ".into(),
                reply: reply.clone(),
                ..Draft::default()
            },
        )]);
        assert!(take_for_send(&mut drafts, &key).reply.is_none());
        assert_eq!(drafts[&key].reply, reply);
        drafts.get_mut(&key).unwrap().text = "answer".into();
        assert_eq!(take_for_send(&mut drafts, &key).reply, reply);
        assert!(!drafts.contains_key(&key));
    }

    #[test]
    fn keys_and_text() {
        let chat = ChatId("c".into());
        assert_eq!(DraftKey::field(chat.clone(), None), DraftKey::Chat(chat.clone()));
        assert_eq!(
            DraftKey::field(chat.clone(), Some(5)),
            DraftKey::Thread(chat.clone(), 5)
        );
        assert!(!DraftKey::Edit(chat.clone(), 5).kept());
        let mut d = Drafts::new();
        assert!(!chat_has_text(&d, &chat));
        d.insert(
            DraftKey::Thread(chat.clone(), 5),
            Draft {
                text: "hi".into(),
                ..Draft::default()
            },
        );
        assert!(chat_has_text(&d, &chat));
        assert!(!chat_has_text(&d, &ChatId("other".into())));
        // Spaces are kept for the field, but listed nowhere.
        let spaces = Draft {
            text: "  ".into(),
            ..Draft::default()
        };
        assert!(!spaces.is_empty() && !spaces.has_text());
        assert!(Draft::default().is_empty());
    }

    #[test]
    fn options_and_retry_survive_reload_but_edits_get_a_new_payload() {
        let old: Draft = serde_json::from_str(r#"{"text":"x","reply":null}"#).unwrap();
        assert_eq!(old.options, SendOptions::default());
        let draft = Draft {
            options: SendOptions {
                important: true,
                silent: true,
                follows: true,
            },
            retry: Some(TextRetry {
                send: TextSend {
                    id: "s1".into(),
                    part: 2,
                },
                parts: ["x".to_owned()].into(),
                before: None,
            }),
            ..old
        };
        let mut loaded: Draft = serde_json::from_str(&serde_json::to_string(&draft).unwrap()).unwrap();
        assert_eq!(loaded, draft);
        loaded.edited();
        assert!(loaded.retry.is_none() && !loaded.options.follows);
        assert!(loaded.options.silent && loaded.options.important);
    }

    /// A failed text back in the field may have come: with its switches changed, or typed back after a change, it
    /// goes under the same ids still. Another text is another message (#145).
    #[test]
    fn a_failed_text_keeps_its_ids_until_it_is_another() {
        let c = crate::ops::test_ctx();
        let key = DraftKey::Chat(ChatId("c".into()));
        let retry = TextRetry {
            send: TextSend {
                id: "s1".into(),
                part: 1,
            },
            parts: ["hello".to_owned()].into(),
            before: None,
        };
        let mut failed = Draft {
            text: "hello".into(),
            retry: Some(retry.clone()),
            ..Draft::default()
        };
        failed.options.follows = true;
        put(c, &key, failed.clone());
        let same = || get(c, &key).same_retry().cloned();
        change_options(c, &key, |o| (o.important, o.silent) = (true, true));
        assert_eq!(same(), Some(retry.clone()));
        assert!(get(c, &key).options.important && get(c, &key).options.follows);
        for typed in ["hello!", "hello!!"] {
            set_text(c, &key, typed, None);
            assert_eq!(same(), None);
            assert!(!get(c, &key).options.follows);
        }
        // Between runs too.
        let kept = serde_json::to_string(&get(c, &key)).unwrap();
        put(c, &key, serde_json::from_str(&kept).unwrap());
        change_options(c, &key, |o| (o.important, o.silent) = (false, false));
        set_text(c, &key, "hello", None);
        assert_eq!(get(c, &key), failed);
        // Sending trims these.
        for typed in ["hello ", "\n hello \n", "hello, ", " hello"] {
            set_text(c, &key, typed, None);
            assert_eq!(same().is_some(), typed != "hello, ", "{typed:?}");
            assert_eq!(get(c, &key).options.follows, same().is_some());
        }
        assert_eq!(same(), Some(retry.clone()));
        // Cleared and typed anew, also with a switch that keeps the draft meanwhile.
        change_options(c, &key, |o| o.silent = true);
        set_text(c, &key, "", None);
        set_text(c, &key, "hello", None);
        assert_eq!((same(), get(c, &key).options.silent), (None, true));
        put(c, &key, failed.clone());
        set_reply(
            c,
            &key,
            Some(ReplyTarget {
                msg: mostik_core::mock::demo(1_794_300_000_000_000).messages.remove(0),
                quote: None,
            }),
        );
        assert_eq!(same(), None);
    }

    /// Telemost may have the attempt to schedule a draft whatever the user does to the field: it is kept, and
    /// the draft changed back is the one that went (#177).
    #[test]
    fn an_attempt_to_schedule_outlives_the_changes_of_its_draft() {
        let c = crate::ops::test_ctx();
        let key = DraftKey::Chat(ChatId("c".into()));
        let went = Draft {
            text: "later".into(),
            schedule_retry: Some(TextSend {
                id: "up-1".into(),
                part: 0,
            }),
            schedule_at: Some(50),
            ..Draft::default()
        };
        put(c, &key, went.clone());
        let kept = || {
            let draft = get(c, &key);
            assert_eq!(
                (draft.schedule_retry, draft.schedule_at),
                (went.schedule_retry.clone(), Some(50))
            );
            draft.schedule_was.is_none()
        };
        let reply = ReplyTarget {
            msg: mostik_core::mock::demo(1_794_300_000_000_000).messages.remove(0),
            quote: None,
        };
        change_options(c, &key, |o| o.silent = true);
        assert!(!kept());
        set_reply(c, &key, Some(reply.clone()));
        set_text(c, &key, "later!", None);
        assert!(!kept());
        // Between runs too.
        let saved = serde_json::to_string(&get(c, &key)).unwrap();
        put(c, &key, serde_json::from_str(&saved).unwrap());
        // Back one by one: the same message only once all are.
        change_options(c, &key, |o| o.silent = false);
        assert!(!kept());
        set_text(c, &key, "later", None);
        assert!(!kept());
        set_reply(c, &key, None);
        assert!(kept());
        assert_eq!(get(c, &key), went);
        // Another person of the same name is mentioned; one picked for a name not in the text is not.
        let mention = Draft {
            text: "later @Ann".into(),
            picked: [("Ann".to_owned(), UserId("ann-1".into()))].into(),
            ..went.clone()
        };
        put(c, &key, mention);
        for name in ["Bob", "An"] {
            pick(c, &key, name.into(), UserId("other".into()));
            assert!(kept());
        }
        pick(c, &key, "Ann".into(), UserId("ann-2".into()));
        assert!(!kept());
        // The message replied to is deleted: it went as a reply.
        let replied = Draft {
            reply: Some(reply.clone()),
            ..went.clone()
        };
        put(c, &key, replied);
        forget_message(c, &reply.msg.chat_id, reply.msg.ts);
        assert!(!kept());
        // Cleared, the field begins anew.
        put(c, &key, went.clone());
        change_options(c, &key, |o| o.silent = true);
        set_text(c, &key, "", None);
        set_text(c, &key, "later", None);
        let anew = get(c, &key);
        assert_eq!(
            (anew.schedule_retry, anew.schedule_at, anew.schedule_was),
            (None, None, None)
        );
    }

    /// The text of a failed message typed back is that message again, but not with another person of the name picked.
    #[test]
    fn another_person_picked_makes_a_failed_text_another_message() {
        let c = crate::ops::test_ctx();
        let key = DraftKey::Chat(ChatId("0/0/a".into()));
        let failed = Draft {
            text: "@Ann".into(),
            picked: [("Ann".to_owned(), UserId("ann-1".into()))].into(),
            retry: Some(TextRetry {
                send: TextSend {
                    id: "up-1".into(),
                    part: 0,
                },
                parts: ["@ann-1".to_owned()].into(),
                before: None,
            }),
            ..Draft::default()
        };
        put(c, &key, failed.clone());
        // Each way, and back to the first one.
        for (user, same) in [("ann-1", true), ("ann-2", false), ("ann-1", true)] {
            set_text(c, &key, "@An", None);
            // One not in the failed text changes nothing.
            pick(c, &key, "Bob".into(), UserId("bob".into()));
            pick(c, &key, "Ann".into(), UserId(user.into()));
            set_text(c, &key, "@Ann ", None);
            assert_eq!(get(c, &key).same_retry().is_some(), same, "{user}");
        }
        // Everyone in place of a person called so.
        let all = Draft {
            text: "@all".into(),
            picked: [("all".to_owned(), UserId("all-1".into()))].into(),
            ..failed
        };
        put(c, &key, all);
        assert!(get(c, &key).same_retry().is_some());
        pick_everyone(c, &key);
        assert!(get(c, &key).same_retry().is_none());
    }

    /// Two people of one name picked in two drafts stay apart, between runs too; the text emptied
    /// takes its picks along.
    #[test]
    fn each_draft_keeps_whom_it_mentions() {
        let draft = |id: &str| Draft {
            text: "@Alex Smith ".into(),
            picked: [("Alex Smith".to_owned(), UserId(id.into()))].into(),
            ..Draft::default()
        };
        let drafts = [draft("one"), draft("two")];
        let loaded: Vec<Draft> = serde_json::from_str(&serde_json::to_string(&drafts).unwrap()).unwrap();
        assert_eq!(loaded, drafts);
        let emptied = Draft {
            text: String::new(),
            ..draft("one")
        };
        assert!(emptied.is_empty());
        assert!(!serde_json::to_string(&Draft::default()).unwrap().contains("picked"));
    }

    /// The format kept between runs: keys tagged by kind, as a list of pairs.
    #[test]
    fn stored_format() {
        let chat = ChatId("0/0/a".into());
        let list = vec![(
            DraftKey::Thread(chat, 7),
            Draft {
                text: "x".into(),
                ..Draft::default()
            },
        )];
        assert_eq!(
            serde_json::to_value(&list).unwrap(),
            serde_json::json!([[{"Thread": ["0/0/a", 7]}, {"text": "x", "reply": null}]])
        );
    }
}
