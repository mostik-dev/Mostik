//! Actions on messages: sending with mentions and replies, editing, deleting, reactions,
//! marks, typing, "Mark unread", pins and forwarding.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::future::poll_fn;
use std::task::{Poll, Waker};

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;
use mostik_ipc::cmd::TextSend;

use crate::app::Ctx;
use crate::app::drafts::{self, DraftKey};
use crate::bridge;
use crate::i18n::tr;

use super::snapshot::{remove, upsert};
use super::{failed, now_mcs};

thread_local! {
    /// The invitations to a call being sent now, by their id in the queue: the call ending leaves
    /// them to say how they went.
    static STARTED: std::cell::RefCell<HashSet<String>> = Default::default();
}

/// People picked from `@` suggestions or named in an edited message, by the name the text shows:
/// sending turns `@Name` into their `@<guid>` even when the name is not unique. Each text has its
/// own: another person of the same name may be in the draft of another chat.
pub type Picks = BTreeMap<String, UserId>;

/// People the text may name in `@Name` mentions, as `(name, id)` for
/// [`mostik_core::markup::names_to_ids`]: the ones `picked` for it, then everyone known whose name
/// is unique. One called "all" only when picked: typed, `@all` is everyone.
fn mention_targets(s: &Snapshot, picked: &Picks) -> Vec<(String, String)> {
    let mut known: Vec<(String, String)> = picked.iter().map(|(name, id)| (name.clone(), id.0.clone())).collect();
    let mut of_name: HashMap<&str, usize> = HashMap::new();
    for u in &s.users {
        *of_name.entry(&u.display_name).or_default() += 1;
    }
    for u in s.users.iter().filter(|u| u.has_name()) {
        let unique = of_name.get(u.display_name.as_str()) == Some(&1);
        let everyone = u.display_name.eq_ignore_ascii_case(markup::MENTION_ALL);
        if unique && !everyone && !picked.contains_key(&u.display_name) {
            known.push((u.display_name.clone(), u.id.0.clone()));
        }
    }
    known
}

/// Whether `text` mentions another person by the name of `user`, picked before (`picked`). Mentioned by the name too,
/// `user` would take that one's place: they are mentioned by their id, as in a text to edit.
pub fn names_another(s: &Snapshot, text: &str, picked: &Picks, user: &User) -> bool {
    let name = &user.display_name;
    if picked.get(name).is_none_or(|id| *id == user.id) {
        return false;
    }
    let sent = |picked: &Picks| markup::names_to_ids(text, &mention_targets(s, picked));
    let mut then = picked.clone();
    then.insert(name.clone(), user.id.clone());
    sent(picked) != sent(&then)
}

/// Text to send: `@Name` mentions become `@<guid>`, the way Telemost writes them.
pub(super) fn with_mention_ids(c: Ctx, text: &str, picked: &Picks) -> String {
    if !text.contains('@') {
        return text.to_owned();
    }
    let targets = c.snap.with_untracked(|s| mention_targets(s, picked));
    mostik_core::markup::names_to_ids(text, &targets)
}

/// What the composer replies to: a message of its chat or thread, and the quoted fragment.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReplyTarget {
    pub msg: Message,
    pub quote: Option<String>,
}

impl ReplyTarget {
    /// The original as the reply shows it above its text.
    fn forwarded(&self, c: Ctx) -> Forwarded {
        let m = &self.msg;
        Forwarded {
            author: m.author.clone(),
            author_name: c
                .snap
                .with_untracked(|s| s.user(&m.author).map(|u| u.display_name.clone()))
                .unwrap_or_default(),
            ts: m.ts,
            chat_id: Some(m.chat_id.clone()),
            text: m.text.clone(),
            attachments: m.attachments.clone(),
            quote: self.quote.clone(),
            media: m.media.clone(),
            reply: true,
        }
    }
}

/// Starts a reply to `msg` (quoting `quote`, when given) in the composer of its chat or thread.
pub fn start_reply(c: Ctx, msg: Message, quote: Option<String>) {
    c.editing.set(None);
    let quote = quote.map(|q| q.trim().to_owned()).filter(|q| !q.is_empty());
    let key = DraftKey::field(msg.chat_id.clone(), msg.thread_parent);
    drafts::set_reply(c, &key, Some(ReplyTarget { msg, quote }));
}

/// Send exactly one frozen part. Its echo may arrive before the command answers.
async fn send_part(c: Ctx, out: &Outgoing, send: TextSend) -> Result<Message, String> {
    let (chat, thread, options) = (&out.chat, out.thread, out.options);
    let reply = &out.reply;
    let me = c.snap.with_untracked(|s| s.me.clone());
    let reply_ref = reply.as_ref().map(|r| bridge::ReplyRef {
        ts: r.msg.ts,
        quote: r.quote.clone(),
    });
    let local = |sent: bridge::Sent, text: String| Message {
        chat_id: chat.clone(),
        ts: sent.ts,
        author: me,
        text,
        thread_parent: thread,
        edited: false,
        important: options.important,
        reactions: vec![],
        thread: None,
        seq_no: sent.seq_no,
        attachments: vec![],
        forwarded: vec![],
        call: None,
        system: None,
        media: out
            .sticker
            .clone()
            .map(Media::Sticker)
            .or_else(|| out.voice.as_ref().map(|v| Media::Voice(super::recording::as_voice(v)))),
        personal_mention: false,
        reads: None,
    };
    let demo = || bridge::Sent {
        ts: now_mcs(),
        seq_no: 0,
    };
    let mut message = if let Some(sticker) = &out.sticker {
        // The user may have lost the right while this waited behind another message or a retry.
        if !sticker.sendable() || !c.snap.with_untracked(|s| super::stickers::allowed(s, &out.key())) {
            return Err(tr().stickers_denied.into());
        }
        let sent = if c.live {
            bridge::send_sticker(mostik_ipc::cmd::SendStickerArgs {
                send,
                chat_id: chat.clone(),
                thread,
                reply: reply_ref,
                sticker: sticker.clone(),
            })
            .await?
        } else {
            demo()
        };
        local(sent, String::new())
    } else if let Some(voice) = &out.voice {
        // The file Telemost keeps it in: the recording itself is forgotten once sent.
        let (sent, file_id) = if c.live {
            let sent = bridge::send_voice(mostik_ipc::cmd::SendVoiceArgs {
                send,
                chat_id: chat.clone(),
                thread,
                recording: voice.id,
                reply: reply_ref,
                options,
            })
            .await?;
            (
                bridge::Sent {
                    ts: sent.ts,
                    seq_no: sent.seq_no,
                },
                sent.file_id,
            )
        } else {
            (demo(), super::recording::file_id(voice.id))
        };
        let mut message = local(sent, String::new());
        if let Some(Media::Voice(v)) = message.media.as_mut() {
            v.file_id = file_id;
        }
        message
    } else {
        let text = out
            .parts
            .front()
            .filter(|s| split::utf16_len(s) <= split::MESSAGE_LIMIT)
            .ok_or(mostik_ipc::cmd::MESSAGE_TOO_LONG)?;
        if c.live {
            bridge::send_message(send, &chat.0, text, thread, reply_ref, options)
                .await?
                .messages
                .into_iter()
                .next()
                .ok_or(super::DELIVERY_UNKNOWN)?
        } else {
            local(demo(), text.clone())
        }
    };
    if let Some(r) = reply {
        message.forwarded = vec![r.forwarded(c)];
    }
    Ok(message)
}

/// Text as the user sees and edits it: `@<guid>` mentions become `@Name`, with whom they name.
/// Of two people of one name the second stays `@<guid>`: the text would name the first one twice.
pub fn named_text(c: Ctx, text: &str) -> (String, Picks) {
    named_beside(c, text, &Picks::new())
}

/// As [`named_text`], for a text shown where names mean the people `picked` already.
fn named_beside(c: Ctx, text: &str, picked: &Picks) -> (String, Picks) {
    if !text.contains('@') {
        return (text.to_owned(), Picks::new());
    }
    let mut names = c.snap.with_untracked(Snapshot::mention_names);
    names
        .ids
        .retain(|(id, name)| picked.get(name).is_none_or(|user| user.0 == *id));
    let (text, named) = names.with(|who| markup::ids_to_distinct_names(text, who));
    (text, named.into_iter().map(|(name, id)| (name, UserId(id))).collect())
}

/// One pending or failed send. Text and stickers are saved across restarts ([`Outgoing::saved_texts`]).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Outgoing {
    /// Stable across retries. Identifies text parts, upload progress and cancellations.
    pub id: String,
    pub chat: ChatId,
    pub thread: Option<Timestamp>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker: Option<Sticker>,
    /// A recorded voice message. The backend keeps its file while the app runs only: not saved
    /// across restarts.
    #[serde(skip)]
    pub voice: Option<mostik_ipc::RecordedVoice>,
    #[serde(skip)]
    pub files: Vec<OutFile>,
    /// First unsent text part, or zero for a sticker. None for the upload stage, including its captions.
    text_part: Option<u32>,
    /// Exact wire parts remaining. Display text may have different separators and mentions.
    #[serde(default)]
    parts: VecDeque<String>,
    reply: Option<ReplyTarget>,
    /// Why it was not sent.
    pub failed: Option<String>,
    /// Tries so far: a retry that fails as the one before shows that it did try.
    pub attempts: u32,
    /// When it was sent, for its place among the messages.
    pub ts: Timestamp,
    /// How it goes: without a sound, as important.
    pub options: bridge::SendOptions,
    /// Whom its `@Name` mentions are of.
    #[serde(default, skip_serializing_if = "Picks::is_empty")]
    picked: Picks,
    /// An invitation to a call ("Invite" in the call window): it goes only while that call and
    /// session last, and is never kept across restarts.
    #[serde(skip)]
    invite: Option<super::calls::InviteTag>,
    /// The page before this one was sending it with files: it may have come as the caption of the images.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    captioned: bool,
}

/// A file of an [`Outgoing`] message.
#[derive(Clone, Debug, PartialEq)]
pub struct OutFile {
    pub file: bridge::PendingFile,
    /// Bytes uploaded so far.
    pub sent: u64,
    pub cancelled: bool,
}

impl OutFile {
    /// Uploaded whole: too late to cancel.
    pub fn done(&self) -> bool {
        self.file.size > 0 && self.sent >= self.file.size
    }
}

/// Take the files now, including when a text reply must go first. A file attached while
/// waiting for that reply belongs to the next message.
pub fn send(c: Ctx, chat: ChatId, text: String, thread: Option<Timestamp>, draft: drafts::Draft) {
    super::dates::to_recent_for(c, &chat, thread);
    super::threads::to_latest_for(c, &chat, thread);
    let files = c
        .pending_files
        .try_update(|all| all.remove(&(chat.clone(), thread)))
        .flatten()
        .unwrap_or_default();
    // A text that may have come already goes by itself under its own id, not anew with the files.
    let text_first = files.is_empty() || draft.reply.is_some() || draft.same_retry().is_some();
    let retry = draft.retry.filter(|r| r.before.is_none());
    let drafts::TextRetry {
        send: TextSend { id, part },
        parts,
        ..
    } = retry.unwrap_or_else(|| drafts::TextRetry {
        send: TextSend {
            id: format!("up-{:x}", super::random_u64()),
            part: 0,
        },
        parts: VecDeque::new(),
        before: None,
    });
    let out = Outgoing {
        id,
        sticker: None,
        voice: None,
        text_part: text_first.then_some(part),
        parts,
        chat,
        thread,
        text,
        files: files
            .into_iter()
            .map(|file| OutFile {
                file,
                sent: 0,
                cancelled: false,
            })
            .collect(),
        reply: draft.reply,
        failed: None,
        attempts: 1,
        ts: super::now_mcs(),
        options: draft.options,
        picked: draft.picked,
        invite: None,
        captioned: false,
    };
    start_send(c, out);
}

/// Sends the voice message kept in field `key`, with the field's reply. The text stays for the caller to
/// send after it.
pub fn send_voice(c: Ctx, key: &DraftKey, options: bridge::SendOptions) -> bool {
    let thread = match key {
        DraftKey::Chat(_) => None,
        DraftKey::Thread(_, parent) => Some(*parent),
        DraftKey::Edit(..) => return false,
    };
    let Some(voice) = super::recording::take(c, key) else {
        return false;
    };
    let reply = drafts::take_sticker_reply(c, key);
    let mut out = Outgoing::voice(
        format!("up-{:x}", super::random_u64()),
        now_mcs(),
        key.chat().clone(),
        thread,
        voice,
        reply,
    );
    out.options = options;
    super::dates::to_recent_for(c, &out.chat, out.thread);
    super::threads::to_latest_for(c, &out.chat, out.thread);
    start_send(c, out);
    true
}

/// Send the sticker by itself. Only the reply belongs to this send. In particular
/// pending attachments, the text and its selection stay with the composer.
pub fn send_sticker(c: Ctx, key: &DraftKey, sticker: Sticker) -> bool {
    let Some(out) = prepare_sticker(c, key, sticker, format!("up-{:x}", super::random_u64()), now_mcs()) else {
        return false;
    };
    super::dates::to_recent_for(c, &out.chat, out.thread);
    super::threads::to_latest_for(c, &out.chat, out.thread);
    start_send(c, out);
    true
}

fn prepare_sticker(c: Ctx, key: &DraftKey, sticker: Sticker, id: String, ts: Timestamp) -> Option<Outgoing> {
    if !sticker.sendable()
        || !c.snap.with_untracked(|s| super::stickers::allowed(s, key))
        || key.chat() != &c.current.get_untracked()
    {
        return None;
    }
    let thread = match key {
        DraftKey::Chat(_) => None,
        DraftKey::Thread(_, parent) if Some(*parent) == c.thread.get_untracked() => Some(*parent),
        _ => return None,
    };
    if c.drafts
        .with_untracked(|d| d.get(key).is_some_and(drafts::Draft::blocks_stickers))
    {
        return None;
    }
    let reply = drafts::take_sticker_reply(c, key);
    Some(Outgoing::sticker(id, ts, key.chat().clone(), thread, sticker, reply))
}

/// Sends the invitation `text` to `chat` through the queue of its field, as if typed there and
/// sent: shown at once, confirmed by its echo. One that fails leaves the queue and is said with the
/// others of its "Invite" (see `fail_text`): it is not retried. It goes as it is, one message, with no `@Name` read in it; the caller checks its length. The files
/// waiting in that field stay there, and the chat, if open, stays where it is read.
pub(super) fn send_invitation(c: Ctx, chat: ChatId, text: String, tag: super::calls::InviteTag) {
    let id = format!("up-{:x}", super::random_u64());
    start_send(c, invitation(id, super::now_mcs(), chat, text, tag));
}

/// The queue's record of an invitation: its one part ready as it is.
fn invitation(id: String, ts: Timestamp, chat: ChatId, text: String, tag: super::calls::InviteTag) -> Outgoing {
    Outgoing {
        id,
        text_part: Some(0),
        sticker: None,
        voice: None,
        parts: VecDeque::from([text.clone()]),
        chat,
        thread: None,
        text,
        files: vec![],
        reply: None,
        failed: None,
        attempts: 1,
        ts,
        options: bridge::SendOptions::default(),
        picked: Picks::new(),
        invite: Some(tag),
        captioned: false,
    }
}

/// Takes out of the queue the invitations that have not begun to go: their call is over. One being
/// sent stays, to say whether it went.
pub(super) fn drop_invitations(c: Ctx) {
    let unstarted = |m: &Outgoing| m.invite.is_some() && !STARTED.with_borrow(|s| s.contains(&m.id));
    let dropped: Vec<_> = c.outbox.with_untracked(|o| {
        o.iter()
            .filter(|m| unstarted(m))
            .filter_map(|m| m.invite.clone())
            .collect()
    });
    if dropped.is_empty() {
        return;
    }
    c.outbox.update(|o| o.retain(|m| !unstarted(m)));
    for tag in &dropped {
        super::calls::invite_done(tag);
    }
}

/// Show each text immediately. Only one worker sends text in each chat or thread.
fn enqueue_text(outbox: &mut Vec<Outgoing>, sending: &mut HashSet<DraftKey>, out: Outgoing) -> Option<DraftKey> {
    let key = out.key();
    outbox.push(out);
    sending.insert(key.clone()).then_some(key)
}

fn next_text(outbox: &[Outgoing], key: &DraftKey) -> Option<(Outgoing, TextSend)> {
    outbox
        .iter()
        .filter(|m| m.failed.is_none() && m.key() == *key)
        .find_map(|m| m.text_send().map(|send| (m.clone(), send)))
}

fn start_send(c: Ctx, mut out: Outgoing) {
    // Uploads can take minutes. Keep their rows in the outbox without claiming a text worker.
    if out.text_part.is_none() {
        let id = out.id.clone();
        c.outbox.update(|o| o.push(out));
        spawn_local(upload(c, id));
        return;
    }
    let picked = out.picked.clone();
    out.prepare_parts(
        |text| with_mention_ids(c, text, &picked),
        || c.snap.with_untracked(Snapshot::mention_names),
    );
    // Restored to the field and edited, it mentions the same people, whoever else is known by then. The text stays as
    // it was written: a name in it is of the one picked for it, whom else of that name an id mentions there.
    for part in &out.parts {
        for (name, id) in named_text(c, part).1 {
            out.picked.entry(name).or_insert(id);
        }
    }
    let Some(key) = enqueue_text(&mut c.outbox.write(), &mut c.sending.write(), out) else {
        return;
    };
    spawn_local(async move {
        while let Some((out, send)) = c.outbox.with_untracked(|o| next_text(o, &key)) {
            // An invitation to a call over, or from another session, is not sent.
            if let Some(tag) = &out.invite
                && !super::calls::invite_current(c, tag)
            {
                leptos::logging::log!("an invitation to a call that is over is not sent");
                c.outbox.update(|o| o.retain(|m| m.id != out.id));
                super::calls::invite_done(tag);
                continue;
            }
            let payload = send.payload(0);
            if out.invite.is_some() {
                STARTED.with_borrow_mut(|s| s.insert(out.id.clone()));
            }
            let result = send_part(c, &out, send).await;
            if out.invite.is_some() {
                STARTED.with_borrow_mut(|s| s.remove(&out.id));
            }
            // An echo may already have confirmed this part while we waited.
            if c.outbox.with_untracked(|o| o.iter().any(|m| m.matches(&key, &payload))) {
                match result {
                    Ok(message) => {
                        acknowledge(c, &key, &payload);
                        take_sent(c, message);
                    }
                    Err(why) => fail_text(c, &key, &out, why),
                }
            }
            // After its failure is said: the last one of its "Invite" forgets them all.
            if let Some(tag) = &out.invite {
                super::calls::invite_done(tag);
            }
        }
        c.sending.update(|busy| {
            busy.remove(&key);
        });
    });
}

fn fail_text(c: Ctx, key: &DraftKey, out: &Outgoing, why: String) {
    // An invitation that could not go is said with the others of its "Invite" and leaves the queue:
    // neither the field nor a row keeps it to retry, as its call may be over by then. To invite
    // again is "Invite" again.
    if let Some(tag) = &out.invite {
        c.outbox.update(|o| o.retain(|m| m.id != out.id));
        return super::calls::invite_failed(c, tag, super::in_own_words(&why));
    }
    if out.can_restore(&drafts::get(c, key), has_attachments(c, &out.chat, out.thread)) {
        let Some(pending) = c.outbox.try_update(|o| take_pending(o, &out.id)).flatten() else {
            return;
        };
        let text = escaped_text(c, &pending.text);
        let reason = super::in_own_words(&why);
        let reason = if pending.options.follows {
            tr().partly_sent(&reason)
        } else {
            reason
        };
        report_unsent(c, &out.chat, Some(&reason));
        c.drafts.update(|all| {
            all.insert(key.clone(), pending.into_draft(text));
        });
    } else {
        report_unsent(c, &out.chat, None);
        c.outbox.update(|o| {
            if let Some(m) = o.iter_mut().find(|m| m.id == out.id) {
                m.failed = Some(why);
            }
        });
    }
}

fn escaped_text(c: Ctx, text: &str) -> String {
    super::plugins::escaped(text, |name| super::plugins::is_command(c, name))
}

/// The first of the command answer and the author's echo confirms a part. A late echo after a
/// timeout may also confirm an unchanged retry in the composer.
pub(super) fn acknowledge(c: Ctx, key: &DraftKey, payload: &str) {
    if let Some((sticker, voice)) = c.outbox.with_untracked(|o| {
        o.iter()
            .find(|m| m.matches(key, payload))
            .map(|m| (m.sticker.clone(), m.voice.as_ref().map(|v| v.id)))
    }) {
        if let Some(sticker) = sticker {
            super::stickers::remember(c, sticker);
        }
        // Confirmed by its echo or the history, the command's answer lost: the backend forgets it too.
        if let Some(id) = voice {
            super::recording::forget(c, id);
        }
        let upload_id = c
            .outbox
            .try_update(|o| confirm_pending(o, key, payload, |s| named_text(c, s)))
            .flatten();
        if let Some(id) = upload_id {
            spawn_local(upload(c, id));
        }
    } else if c
        .drafts
        .with_untracked(|all| all.get(key).is_some_and(|d| d.retry.is_some()))
    {
        c.drafts.update(|all| {
            confirm_restored(all, key, payload, |s| {
                let (text, picked) = named_text(c, s);
                (escaped_text(c, &text), picked)
            });
        });
    }
}

/// Hand off the files exactly once, when the final part of a pending reply is confirmed.
/// A late echo for a failed send leaves its files for an explicit retry. `display` tells the text of the parts left
/// ([`named_text`]) with whom it names: a name in the part confirmed may be of another person.
fn confirm_pending(
    outbox: &mut Vec<Outgoing>,
    key: &DraftKey,
    payload: &str,
    display: impl FnOnce(&str) -> (String, Picks),
) -> Option<String> {
    let i = outbox.iter().position(|m| m.matches(key, payload))?;
    let out = &mut outbox[i];
    out.parts.pop_front();
    if out.parts.is_empty() && out.files.is_empty() {
        outbox.remove(i);
        return None;
    }
    out.reply = None;
    out.options.follows = true;
    if out.parts.is_empty() {
        out.text_part = None;
        out.text.clear();
        return out.failed.is_none().then(|| out.id.clone());
    }
    out.text_part = out.text_part.map(|n| n + 1);
    (out.text, out.picked) = display(&out.parts.make_contiguous().join("\n"));
    None
}

fn confirm_restored(
    all: &mut drafts::Drafts,
    key: &DraftKey,
    payload: &str,
    display: impl FnOnce(&str) -> (String, Picks),
) {
    let Some(draft) = all.get_mut(key) else { return };
    let Some(retry) = draft.retry.as_mut().filter(|r| r.send.payload(0) == payload) else {
        return;
    };
    // Changed since, what the field has is a message of its own.
    if retry.before.is_some() {
        draft.retry = None;
        return;
    }
    retry.parts.pop_front();
    if retry.parts.is_empty() {
        all.remove(key);
        return;
    }
    retry.send.part += 1;
    draft.reply = None;
    draft.options.follows = true;
    draft.caret = None;
    (draft.text, draft.picked) = display(&retry.parts.make_contiguous().join("\n"));
}

fn take_pending(outbox: &mut Vec<Outgoing>, id: &str) -> Option<Outgoing> {
    let i = outbox.iter().position(|m| m.id == id && m.failed.is_none())?;
    Some(outbox.remove(i))
}

fn failure_toast(snapshot: &Snapshot, chat: &ChatId, reason: Option<&str>) -> String {
    let title = snapshot
        .chat(chat)
        .map(|ch| crate::app::display_title(snapshot, ch))
        .unwrap_or_else(|| chat.0.clone());
    let message = tr().not_sent_to(&title);
    match reason {
        Some(why) => format!("{message}: {why}"),
        None => message,
    }
}

fn report_unsent(c: Ctx, chat: &ChatId, reason: Option<&str>) {
    super::report(c, c.snap.with_untracked(|s| failure_toast(s, chat, reason)));
}

/// How much earlier than a send by this clock its message may be by Telemost's (µs).
const CLOCKS_APART: Timestamp = 5 * 60 * 1_000_000;
/// Pages [`check_unconfirmed`] goes through from there, before the latest one.
const PAGES_ON: usize = 5;

/// Looks in the history for the texts that are not known to have come, after a start or a reconnection: their
/// echo may have come with nobody to hear it (#145). One found is confirmed, as by its echo.
pub(super) fn check_unconfirmed(c: Ctx) {
    if !c.live {
        return;
    }
    let places = unconfirmed(c);
    if places.is_empty() {
        return;
    }
    spawn_local(async move {
        for (key, sent_at) in places {
            let (chat, thread) = match &key {
                DraftKey::Chat(chat) => (chat, None),
                DraftKey::Thread(chat, parent) => (chat, Some(*parent)),
                DraftKey::Edit(..) => continue,
            };
            // From the first send on.
            let since = sent_at.map(|ts| bridge::Page::After(ts.saturating_sub(CLOCKS_APART)));
            let mut next = Some(since.unwrap_or(bridge::Page::Latest));
            let mut asked = 0;
            while let Some(request) = next {
                asked += 1;
                let page = match bridge::history(&chat.0, request, thread, None, true).await {
                    Ok(page) => page,
                    Err(e) => {
                        leptos::logging::warn!("check_unconfirmed: {e}");
                        break;
                    }
                };
                confirm_failed(c, &key, &page.sent);
                next = look_on(request, &page, asked).filter(|_| unconfirmed(c).contains_key(&key));
            }
        }
    });
}

/// Where [`check_unconfirmed`] looks after `page`, the `asked`th one: on from it, then in the latest one, as a
/// retry may be later still.
fn look_on(request: bridge::Page, page: &bridge::HistoryPage, asked: usize) -> Option<bridge::Page> {
    let bridge::Page::After(after) = request else {
        return None;
    };
    let on = super::dates::further(page, after, false).filter(|_| asked < PAGES_ON);
    page.more.then(|| on.map_or(bridge::Page::Latest, bridge::Page::After))
}

/// The fields with a text not known to have come: failed in the queue, with when the first of them was sent, or
/// back in the field, which does not say when.
fn unconfirmed(c: Ctx) -> HashMap<DraftKey, Option<Timestamp>> {
    let mut places = HashMap::new();
    c.drafts.with_untracked(|all| {
        let waiting = all.iter().filter(|(_, d)| d.retry.is_some());
        places.extend(waiting.map(|(key, _)| (key.clone(), None)));
    });
    c.outbox.with_untracked(|rows| {
        for m in rows.iter().filter(|m| m.failed.is_some() && m.text_part.is_some()) {
            let at = places.entry(m.key()).or_insert(None);
            *at = Some(at.map_or(m.ts, |ts: Timestamp| ts.min(m.ts)));
        }
    });
    places
}

/// The user's messages with the payload ids `sent` are in the history of field `key`, as a page of it says: what
/// waited there for them is confirmed, part by part.
/// The page's messages go into the feed, so a sticker still on its way is confirmed too: its command may
/// yet fail though the sticker came.
pub(super) fn confirm_found(c: Ctx, key: &DraftKey, sent: &[String]) {
    confirm(c, key, sent, true);
}

/// Of a page only looked into ([`check_unconfirmed`]): what is on its way stays for the push answer or the
/// echo, which bring the message into the feed.
fn confirm_failed(c: Ctx, key: &DraftKey, sent: &[String]) {
    confirm(c, key, sent, false);
}

fn confirm(c: Ctx, key: &DraftKey, sent: &[String], in_feed: bool) {
    loop {
        let row = c.outbox.with_untracked(|rows| {
            let waiting = |m: &&Outgoing| m.failed.is_some() || (in_feed && (m.sticker.is_some() || m.voice.is_some()));
            let rows = rows.iter().filter(|m| m.key() == *key).filter(waiting);
            rows.filter_map(|m| m.found_in(sent)).next()
        });
        let found = row.or_else(|| {
            let payload = c
                .drafts
                .with_untracked(|all| Some(all.get(key)?.retry.as_ref()?.send.payload(0)))?;
            sent.contains(&payload).then_some(payload)
        });
        let Some(payload) = found else { return };
        acknowledge(c, key, &payload);
    }
}

/// Send just the files that have not been cancelled.
async fn upload(c: Ctx, id: String) {
    let Some(out) = c.outbox.with_untracked(|o| o.iter().find(|m| m.id == id).cloned()) else {
        return;
    };
    let paths: Vec<String> = out
        .files
        .iter()
        .filter(|f| !f.cancelled)
        .map(|f| f.file.path.clone())
        .collect();
    let text = with_mention_ids(c, &out.text, &out.picked);
    let (chat, thread, options) = (out.chat, out.thread, out.options);
    let result = bridge::send_files(&chat.0, thread, paths, &text, Some(&id), options).await;
    if !c.outbox.with_untracked(|o| o.iter().any(|m| m.id == id)) {
        return;
    }
    let failure = match result {
        Ok(sent) => {
            for message in sent.messages {
                take_sent(c, message);
            }
            sent.unsent
                .map(|rest| (rest.why, Some((named_text(c, &rest.text), sent.sent_paths))))
        }
        Err(why) => Some((why, None)),
    };
    if let Some((why, rest)) = failure {
        c.outbox.update(|o| {
            if let Some(m) = o.iter_mut().find(|m| m.id == id) {
                if let Some(((text, named), paths)) = rest {
                    m.keep_remaining(text, &paths);
                    m.picked.extend(named);
                }
                m.failed = Some(why);
            }
        });
        report_unsent(c, &chat, None);
    } else {
        // A file cancelled before a retry was not asked for again.
        c.outbox.update(|o| {
            if let Some(sent) = take_pending(o, &id) {
                for f in sent.files.into_iter().filter(|f| f.cancelled) {
                    forget_attachment(c, f.file.path);
                }
            }
        });
    }
}

impl Outgoing {
    fn sticker(
        id: String,
        ts: Timestamp,
        chat: ChatId,
        thread: Option<Timestamp>,
        sticker: Sticker,
        reply: Option<ReplyTarget>,
    ) -> Self {
        Self {
            id,
            ts,
            chat,
            thread,
            sticker: Some(sticker),
            voice: None,
            reply,
            text: String::new(),
            files: vec![],
            text_part: Some(0),
            parts: VecDeque::new(),
            failed: None,
            attempts: 1,
            options: Default::default(),
            picked: Default::default(),
            invite: None,
            captioned: false,
        }
    }

    fn voice(
        id: String,
        ts: Timestamp,
        chat: ChatId,
        thread: Option<Timestamp>,
        voice: mostik_ipc::RecordedVoice,
        reply: Option<ReplyTarget>,
    ) -> Self {
        Self {
            id,
            ts,
            chat,
            thread,
            sticker: None,
            voice: Some(voice),
            reply,
            text: String::new(),
            files: vec![],
            text_part: Some(0),
            parts: VecDeque::new(),
            failed: None,
            attempts: 1,
            options: Default::default(),
            picked: Default::default(),
            invite: None,
            captioned: false,
        }
    }

    /// Freeze mention ids and split once, before the first push. Older saved drafts have no parts.
    fn prepare_parts(&mut self, wire: impl FnOnce(&str) -> String, names: impl FnOnce() -> markup::MentionNames) {
        if self.sticker.is_some() || self.voice.is_some() || !self.parts.is_empty() {
            return;
        }
        let text = wire(&self.text);
        let len = split::utf16_len(&text);
        if len <= split::MESSAGE_LIMIT {
            self.parts.push_back(text);
        } else if len <= split::TEXT_MAX {
            self.parts = names().with(|who| split::split_long(&text, split::MESSAGE_LIMIT, who).into());
        }
    }

    fn key(&self) -> DraftKey {
        DraftKey::field(self.chat.clone(), self.thread)
    }

    fn matches(&self, key: &DraftKey, payload: &str) -> bool {
        self.key() == *key && self.text_send().is_some_and(|send| send.payload(0) == payload)
    }

    fn text_send(&self) -> Option<TextSend> {
        self.text_part.map(|part| TextSend {
            id: self.id.clone(),
            part,
        })
    }

    fn into_draft(self, text: String) -> drafts::Draft {
        drafts::Draft {
            text,
            retry: self.text_send().map(|send| drafts::TextRetry {
                send,
                parts: self.parts,
                before: None,
            }),
            options: self.options,
            reply: self.reply,
            caret: None,
            picked: self.picked,
            schedule_retry: None,
            schedule_at: None,
            schedule_was: None,
        }
    }

    /// The stickers and texts of `outbox` for the next page, after a restart or a session that expired: those going with
    /// files too, without them. The page knows nothing of the files after, and does not send them.
    pub fn saved_texts(outbox: &[Self]) -> Vec<Self> {
        outbox
            .iter()
            // A voice message is not kept: its file is gone with the app.
            .filter(|m| m.invite.is_none() && m.voice.is_none() && (m.sticker.is_some() || !m.text.trim().is_empty()))
            .cloned()
            .map(Self::without_files)
            .collect()
    }

    fn without_files(mut self) -> Self {
        if self.files.iter().any(|f| !f.cancelled) {
            self.failed = Some(super::FILES_NOT_KEPT.into());
        }
        self.files.clear();
        if self.text_part.is_none() {
            self.text_part = Some(0);
            self.captioned = !self.options.follows && split::utf16_len(&self.text) <= split::MESSAGE_LIMIT;
            // The rest of a text cut by the backend: under its id the parts that went have the first numbers.
            if !self.captioned {
                self.id.push_str("-rest");
            }
        }
        self
    }

    /// The payload id of the next part of this text, if a history page with the user's payload ids `sent`
    /// shows that it has come.
    fn found_in(&self, sent: &[String]) -> Option<String> {
        let own = self.text_send()?.payload(0);
        let caption = || self.captioned && sent.contains(&mostik_ipc::cmd::gallery_payload(&self.id));
        (sent.contains(&own) || caption()).then_some(own)
    }

    /// The app may have closed before delivery was confirmed. Never resend automatically.
    pub fn recover(&mut self) {
        if self.failed.is_none() {
            self.failed = Some(super::DELIVERY_UNKNOWN.into());
        }
    }

    fn can_restore(&self, draft: &drafts::Draft, has_files: bool) -> bool {
        self.attempts == 1 && self.fits_field(draft, has_files)
    }

    /// Whether it is a text by itself.
    pub fn is_text(&self) -> bool {
        self.sticker.is_none() && self.voice.is_none() && self.text_part.is_some() && self.files.is_empty()
    }

    /// Whether it can go back into its field: a text by itself, and nothing there now.
    fn fits_field(&self, draft: &drafts::Draft, has_files: bool) -> bool {
        self.is_text() && draft.is_empty() && !has_files
    }

    fn keep_remaining(&mut self, text: String, sent_paths: &[String]) {
        self.text = text;
        self.files.retain(|f| !sent_paths.contains(&f.file.path));
        self.options.follows = true;
    }

    pub fn draft_preview(&self) -> Option<String> {
        self.failed.as_ref()?;
        if self.sticker.is_some() {
            return Some(tr().sticker.into());
        }
        if self.voice.is_some() {
            return Some(tr().voice_message.into());
        }
        let files = self
            .files
            .iter()
            .filter(|f| !f.cancelled)
            .map(|f| plain_file_name(&f.file.name));
        Some(
            std::iter::once(self.text.clone())
                .filter(|t| !t.is_empty())
                .chain(files)
                .collect::<Vec<_>>()
                .join(" · "),
        )
    }
}

/// The messages of `outbox` the user sends from this window to the feed of `chat`, or to its thread
/// `thread`: their ids, and whether each has failed. Not invitations to a call, which go in the
/// background.
///
/// With them, the last message the user sent there outside it, `aside` ([`Ctx::sent_aside`]).
pub fn on_their_way(
    outbox: &[Outgoing],
    aside: Option<&Aside>,
    chat: &ChatId,
    thread: Option<Timestamp>,
) -> Vec<(String, bool)> {
    let aside = aside
        .filter(|(to, of, _)| to == chat && *of == thread)
        .map(|(_, _, n)| (format!("aside-{n}"), false));
    outbox
        .iter()
        .filter(|m| m.chat == *chat && m.thread == thread && m.invite.is_none())
        .map(|m| (m.id.clone(), m.failed.is_some()))
        .chain(aside)
        .collect()
}

/// A message the user sends from this window outside the queue ([`Ctx::outbox`]): to a chat, or to its thread
/// with `Some`, by its number among them.
pub type Aside = (ChatId, Option<Timestamp>, u64);

/// A second press cannot start another attempt while one is already running.
fn take_failed(outbox: &mut Vec<Outgoing>, id: &str) -> Option<Outgoing> {
    let i = outbox.iter().position(|m| m.id == id && m.failed.is_some())?;
    Some(outbox.remove(i))
}

pub fn retry_upload(c: Ctx, id: &str) {
    if let Some(mut out) = c.outbox.try_update(|o| take_failed(o, id)).flatten() {
        show_latest_for(c, &out.chat, out.thread);
        out.failed = None;
        out.attempts += 1;
        for f in &mut out.files {
            f.sent = 0;
        }
        start_send(c, out);
    }
}

/// Whether the text of row `id` that was not sent can go back into its field ([`edit_failed`]).
pub fn can_edit_failed(c: Ctx, id: &str) -> bool {
    c.outbox.with(|o| {
        o.iter().find(|m| m.id == id && m.failed.is_some()).is_some_and(|m| {
            let files = c
                .pending_files
                .with(|all| all.contains_key(&(m.chat.clone(), m.thread)));
            c.drafts
                .with(|all| m.fits_field(all.get(&m.key()).unwrap_or(&drafts::Draft::default()), files))
        })
    })
}

/// "Edit text" on a text that was not sent: it goes back into its field, if that is empty, to be changed or to
/// have files attached. As it is, it keeps its ids.
pub fn edit_failed(c: Ctx, id: &str) {
    if untrack(|| !can_edit_failed(c, id)) {
        return;
    }
    if let Some(out) = c.outbox.try_update(|o| take_failed(o, id)).flatten() {
        let (key, text) = (out.key(), escaped_text(c, &out.text));
        drafts::put(c, &key, out.into_draft(text));
    }
}

/// "Remove" on a message that was not sent: it goes, and so do the pasted files it kept.
pub fn drop_upload(c: Ctx, id: &str) {
    if let Some(gone) = c.outbox.try_update(|o| take_failed(o, id)).flatten() {
        discard(c, gone);
    }
}

fn discard(c: Ctx, gone: Outgoing) {
    if let Some(voice) = &gone.voice {
        super::recording::forget(c, voice.id);
    }
    if gone.text_part.is_some() && gone.files.is_empty() {
        return;
    }
    for f in gone.files {
        forget_attachment(c, f.file.path);
    }
    spawn_local(async move {
        if let Err(e) = bridge::cancel_upload(&gone.id, None).await {
            leptos::logging::warn!("cancel_upload: {e}");
        }
    });
}

/// Drop sends to vanished destinations, including their saved copies. A reply
/// outside a deleted thread keeps its own text but loses the deleted quotation.
pub fn forget_outgoing(c: Ctx, gone: impl Fn(&ChatId, Option<Timestamp>) -> bool) {
    let removed = c.pending_files.try_update(|drafts| {
        drafts
            .extract_if(|(chat, thread), _| gone(chat, *thread))
            .flat_map(|(_, files)| files)
            .collect::<Vec<_>>()
    });
    for file in removed.into_iter().flatten() {
        forget_attachment(c, file.path);
    }
    let voices = c.pending_voice.try_update(|all| {
        all.extract_if(|key, _| match key {
            DraftKey::Chat(chat) => gone(chat, None),
            DraftKey::Thread(chat, parent) => gone(chat, Some(*parent)),
            DraftKey::Edit(..) => false,
        })
        .map(|(_, voice)| voice.id)
        .collect::<Vec<_>>()
    });
    for id in voices.into_iter().flatten() {
        super::recording::forget(c, id);
    }
    let recording_gone = c.recording.with_untracked(|r| {
        r.as_ref().is_some_and(|r| match &r.key {
            DraftKey::Chat(chat) => gone(chat, None),
            DraftKey::Thread(chat, parent) => gone(chat, Some(*parent)),
            DraftKey::Edit(..) => false,
        })
    });
    if recording_gone {
        super::recording::cancel(c);
    }
    if c.outbox.with_untracked(Vec::is_empty) {
        return;
    }
    let removed = prune_outbox(&mut c.outbox.write(), gone);
    for out in removed {
        discard(c, out);
    }
}

fn prune_outbox(outbox: &mut Vec<Outgoing>, gone: impl Fn(&ChatId, Option<Timestamp>) -> bool) -> Vec<Outgoing> {
    outbox
        .extract_if(.., |out| {
            if gone(&out.chat, out.thread) {
                return true;
            }
            if out.reply.as_ref().is_some_and(|r| gone(&r.msg.chat_id, Some(r.msg.ts))) {
                out.reply = None;
            }
            false
        })
        .collect()
}

/// "×" on a file of a message that was not sent: the retry goes without it, as a file Telemost
/// refused would only fail it again. A message left with nothing to send goes away.
pub fn remove_failed_file(c: Ctx, id: &str, path: &str) {
    let empty = c.outbox.with_untracked(|o| {
        o.iter()
            .find(|m| m.id == id)
            .is_some_and(|m| m.text.trim().is_empty() && m.files.iter().all(|f| f.cancelled || f.file.path == path))
    });
    if empty {
        return drop_upload(c, id);
    }
    cancel_file(c, id, path);
    forget_attachment(c, path.to_owned());
}

/// A click on the upload circle of a file: the message goes without it.
pub fn cancel_file(c: Ctx, id: &str, path: &str) {
    c.outbox.update(|o| {
        if let Some(f) = o
            .iter_mut()
            .find(|m| m.id == id)
            .and_then(|m| m.files.iter_mut().find(|f| f.file.path == path))
        {
            f.cancelled = true;
        }
    });
    let (id, path) = (id.to_owned(), path.to_owned());
    spawn_local(async move {
        if let Err(e) = bridge::cancel_upload(&id, Some(&path)).await {
            leptos::logging::warn!("cancel_upload: {e}");
        }
    });
}

/// How far a file of an [`Outgoing`] message has got.
pub fn upload_progress(c: Ctx, p: bridge::UploadProgress) {
    c.outbox.update(|o| {
        if let Some(f) = o
            .iter_mut()
            .find(|m| m.id == p.upload)
            .and_then(|m| m.files.iter_mut().find(|f| f.file.path == p.path))
        {
            f.sent = p.sent;
            f.file.size = p.total;
        }
    });
}

/// Attaches the successful picks and reports any rejected files.
pub fn attach_picked(c: Ctx, chat: ChatId, thread: Option<Timestamp>, picked: mostik_ipc::PickedFiles) {
    let mut errors = pick_errors(&picked);
    attach(c, chat, thread, picked.files, &mut errors);
    if !errors.is_empty() {
        c.error.set(Some(errors.join("\n")));
    }
}

pub fn picked_error(picked: &mostik_ipc::PickedFiles) -> Option<String> {
    let errors = pick_errors(picked);
    (!errors.is_empty()).then(|| errors.join("\n"))
}

fn pick_errors(picked: &mostik_ipc::PickedFiles) -> Vec<String> {
    let mut errors: Vec<_> = picked
        .unopened
        .iter()
        .map(|name| {
            tr().file_open_failed
                .replace("{name}", &mostik_core::plain_file_name(name))
        })
        .collect();
    if picked.limited {
        errors.push(tr().attachment_limit.to_owned());
    }
    errors
}

pub(super) fn forget_dropped(c: Ctx, picked: mostik_ipc::PickedFiles) {
    for file in picked.files {
        forget_attachment(c, file.path);
    }
}

/// Attaches a batch to the composer, replacing selections already there.
pub fn attach_files(c: Ctx, chat: ChatId, thread: Option<Timestamp>, files: Vec<bridge::PendingFile>) {
    let mut errors = Vec::new();
    attach(c, chat, thread, files, &mut errors);
    if !errors.is_empty() {
        c.error.set(Some(errors.join("\n")));
    }
}

fn attach(c: Ctx, chat: ChatId, thread: Option<Timestamp>, files: Vec<bridge::PendingFile>, errors: &mut Vec<String>) {
    if files.is_empty() {
        return;
    }
    if !c
        .snap
        .with_untracked(|s| s.chat(&chat).is_none_or(|ch| ch.can(Right::SendAttachments)))
    {
        for f in files {
            forget_attachment(c, f.path);
        }
        errors.push(tr().no_files_here.into());
        return;
    }
    // Telemost refuses an empty file (`bad_file`), and the whole message with it.
    let (empty, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| f.size == 0);
    if let Some(first) = empty.first() {
        errors.push(tr().empty_file(&mostik_core::plain_file_name(&first.name)));
    }
    for f in empty {
        forget_attachment(c, f.path);
    }
    if files.is_empty() {
        return;
    }
    let replaced = c
        .pending_files
        .try_update(|all| add_files(all.entry((chat, thread)).or_default(), files));
    if let Some((unused, limited)) = replaced {
        for path in unused {
            forget_attachment(c, path);
        }
        if limited && !errors.iter().any(|e| e == tr().attachment_limit) {
            errors.push(tr().attachment_limit.into());
        }
    }
}

/// Adds `files` to the attached `list`: one already there keeps its place and takes the size and
/// time it has now, so its card shows the file as it is (#74).
fn add_files(list: &mut Vec<bridge::PendingFile>, files: Vec<bridge::PendingFile>) -> (Vec<String>, bool) {
    let mut replaced = Vec::new();
    let mut limited = false;
    for f in files {
        let room = list.len() < mostik_ipc::ATTACHMENTS_PER_MESSAGE;
        match list
            .iter_mut()
            .find(|x| x.path == f.path || (f.source.is_some() && x.source == f.source))
        {
            Some(there) => {
                if there.path != f.path {
                    replaced.push(there.path.clone());
                }
                *there = f;
            }
            None if room => list.push(f),
            None => {
                limited = true;
                replaced.push(f.path);
            }
        }
    }
    (replaced, limited)
}

/// Takes the file at `path` off the message being written in `chat` (in the thread of `thread`);
/// the file selection is revoked.
pub fn detach_file(c: Ctx, chat: &ChatId, thread: Option<Timestamp>, path: &str) {
    let key = (chat.clone(), thread);
    c.pending_files.update(|all| {
        if let Some(list) = all.get_mut(&key) {
            list.retain(|f| f.path != path);
            if list.is_empty() {
                all.remove(&key);
            }
        }
    });
    forget_attachment(c, path.to_owned());
}

/// Revokes a selection the composer or outbox no longer uses.
fn forget_attachment(c: Ctx, path: String) {
    if c.live {
        spawn_local(async move {
            if let Err(e) = bridge::forget_file(&path).await {
                leptos::logging::warn!("forget_file: {e}");
            }
        });
    }
}

/// Whether the field has files, without cloning every attachment on submit.
pub fn has_attachments(c: Ctx, chat: &ChatId, thread: Option<Timestamp>) -> bool {
    c.pending_files
        .with_untracked(|all| all.get(&(chat.clone(), thread)).is_some_and(|files| !files.is_empty()))
}

/// A message, for the changes of it going one at a time.
type MessageKey = (ChatId, Timestamp);

thread_local! {
    /// The messages a change is on its way for, with who waits for it to end ([`turn`]).
    static CHANGING: RefCell<HashMap<MessageKey, Vec<Waker>>> = RefCell::new(HashMap::new());
}

/// The one change of message `.0` on its way; the next one goes once this is dropped.
struct Turn(MessageKey);

impl Drop for Turn {
    fn drop(&mut self) {
        let waiting = CHANGING.with_borrow_mut(|all| all.remove(&self.0)).unwrap_or_default();
        waiting.into_iter().for_each(Waker::wake);
    }
}

/// Waits till no other change of message `key` is on its way: an edit sends the message whole, as
/// Telemost has it, and one going together with "Important" would take the mark off (#143).
async fn turn(key: MessageKey) -> Turn {
    poll_fn(|cx| {
        CHANGING.with_borrow_mut(|all| match all.get_mut(&key) {
            Some(waiting) => {
                waiting.push(cx.waker().clone());
                Poll::Pending
            }
            None => {
                all.insert(key.clone(), vec![]);
                Poll::Ready(())
            }
        })
    })
    .await;
    Turn(key)
}

/// Replaces the text of `m`. The new text goes over the message as it is now: `m` is the copy
/// taken when the editor opened, and its reactions and marks may have changed since.
/// `picked` are the people the editor showed by name.
pub async fn edit(c: Ctx, m: Message, text: String, picked: Picks) -> Result<(), String> {
    let key = (m.chat_id.clone(), m.ts);
    c.saving_edits.update(|s| _ = s.insert(key.clone(), text.clone()));
    let text = with_mention_ids(c, &text, &picked);
    let turn = turn(key.clone()).await;
    let sent = if c.live {
        bridge::edit_message(&m, &text, edited_whole(as_it_is(c, &m).as_ref())).await
    } else {
        Ok(())
    };
    drop(turn);
    c.saving_edits.update(|s| _ = s.remove(&key));
    sent?;
    let now = as_it_is(c, &m);
    // Gone meanwhile (deleted, or the chat was left): nothing to show it in.
    if let Some(now) = now {
        upsert(
            c,
            Message {
                text,
                edited: true,
                ..now
            },
            None,
        );
    }
    Ok(())
}

/// Whether an edit of message `now` is to send all it has, not its text alone, which would drop its files
/// and marks; also for one not in the snapshot any more, whose marks are not known.
fn edited_whole(now: Option<&Message>) -> bool {
    now.is_none_or(|m| !m.attachments.is_empty() || !m.forwarded.is_empty() || m.important)
}

/// Message `m` as the snapshot has it now, if it is still there.
fn as_it_is(c: Ctx, m: &Message) -> Option<Message> {
    c.snap.with_untracked(|s| {
        s.messages
            .iter()
            .find(|x| x.chat_id == m.chat_id && x.ts == m.ts)
            .cloned()
    })
}

/// Takes message `m` as the answer to its sending has it. Its push may have come before, also from an attempt
/// before with other switches, and an edit or its deletion after that: what is there is newer.
fn take_sent(c: Ctx, m: Message) {
    let known = c
        .snap
        .with_untracked(|s| s.messages.iter().any(|x| x.chat_id == m.chat_id && x.ts == m.ts));
    if !known && !c.deleted.with_untracked(|d| super::chats::is_deleted(d, &m)) {
        upsert(c, m, None);
    }
}

/// The text a new editor of message `base` opens with: the message's own, or while an edit of it is on its way the
/// text that saves (#184), as going on from the one before it would undo that edit.
pub fn edit_text(c: Ctx, base: &EditBase) -> String {
    let key = (base.msg.chat_id.clone(), base.msg.ts);
    c.saving_edits
        .with_untracked(|s| s.get(&key).cloned())
        .unwrap_or_else(|| base.shown.clone())
}

/// What an editor of a message goes by: the message and its text as the editor shows it, with the people
/// mentioned by name.
#[derive(Clone, Debug)]
pub struct EditBase {
    pub msg: Message,
    pub shown: String,
    /// Whom the names in the editor mean.
    pub picked: Picks,
}

impl EditBase {
    /// `picked` are the people the names in the editor mean already, if it has a draft.
    pub fn new(c: Ctx, msg: Message, mut picked: Picks) -> Self {
        let (shown, named) = named_beside(c, &msg.text, &picked);
        picked.extend(named);
        EditBase { msg, shown, picked }
    }

    /// An edit of the message on its way as the editor was built is over: the editor goes by the message as
    /// it is now, or going back to the text before that edit would look like no change. The names typed in it mean
    /// whom they did: of two people of one name another may be the first now.
    pub fn renewed(self, c: Ctx) -> Self {
        match as_it_is(c, &self.msg) {
            Some(now) => Self::new(c, now, self.picked),
            None => self,
        }
    }

    /// Whether `text` typed is the message's own.
    pub fn unchanged(&self, text: &str) -> bool {
        self.shown.trim() == text.trim()
    }
}

pub fn delete(c: Ctx, m: Message) {
    spawn_local(async move {
        if c.live
            && let Err(e) = bridge::delete_message(&m).await
        {
            return failed(c, tr().err_delete, e);
        }
        remove(c, &m.chat_id, m.ts, m.thread_parent);
    });
}

/// Adds reaction `kind`, or removes it if it is already mine. Telemost keeps one reaction per
/// person on a message, so a new one replaces the one the user had.
pub fn toggle_reaction(c: Ctx, m: &Message, kind: u64) {
    let add = !m.reactions.iter().any(|r| r.kind == kind && r.mine);
    let m = m.clone();
    spawn_local(async move {
        if c.live
            && let Err(e) = bridge::set_reaction(&m, kind, add).await
        {
            return failed(c, tr().err_reaction, e);
        }
        // The resulting reactions arrive as a push; update locally right away so as not to wait.
        c.snap.update(|s| {
            let me = s.me.clone();
            let Some(msg) = s.messages.iter_mut().find(|x| x.chat_id == m.chat_id && x.ts == m.ts) else {
                return;
            };
            if add {
                for r in msg.reactions.iter_mut().filter(|r| r.kind != kind && r.mine) {
                    r.count = r.count.saturating_sub(1);
                    r.mine = false;
                    r.users.retain(|u| u != &me);
                }
            }
            match msg.reactions.iter_mut().find(|r| r.kind == kind) {
                Some(r) if add && !r.mine => {
                    r.count += 1;
                    r.mine = true;
                    r.users.push(me.clone());
                }
                Some(r) if !add && r.mine => {
                    r.count = r.count.saturating_sub(1);
                    r.mine = false;
                    r.users.retain(|u| u != &me);
                }
                Some(_) => {}
                None if add => msg.reactions.push(Reaction {
                    kind,
                    emoji: reactions::emoji(kind).to_owned(),
                    count: 1,
                    mine: true,
                    users: vec![me.clone()],
                }),
                None => {}
            }
            msg.reactions.retain(|r| r.count > 0);
        });
    });
}

pub fn toggle_important(c: Ctx, m: &Message) {
    let m = m.clone();
    let flag = !m.important;
    spawn_local(async move {
        let _turn = turn((m.chat_id.clone(), m.ts)).await;
        if c.live
            && let Err(e) = bridge::set_important(&m, flag).await
        {
            return failed(c, tr().err_important, e);
        }
        c.snap.update(|s| {
            if let Some(msg) = s.messages.iter_mut().find(|x| x.chat_id == m.chat_id && x.ts == m.ts) {
                msg.important = flag;
            }
        });
    });
}

/// Reports typing at most once every 4 seconds.
pub fn typing(c: Ctx, chat: ChatId) {
    if !c.live {
        return;
    }
    let now = js_sys::Date::now();
    if now - c.last_typing.get_untracked() < 4000.0 {
        return;
    }
    c.last_typing.set(now);
    spawn_local(async move {
        let _ = bridge::typing(&chat.0).await;
    });
}

thread_local! {
    /// The number of the last "Mark unread" ([`UnreadMark`]).
    static UNREAD_OP: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A "Mark unread" that keeps its chat unread (see `Ctx::kept_unread`): its number, and what the
/// chat was before it, to put back if Telemost refuses it.
#[derive(Debug, Clone, PartialEq)]
pub struct UnreadMark {
    op: u64,
    unread: u32,
    other_mentions: BTreeSet<Timestamp>,
    personal_mentions: BTreeSet<Timestamp>,
    seen_seq: Option<u64>,
    seen_ts: Timestamp,
    uncounted: Vec<u64>,
    /// The number of the latest message known then: those after it came meanwhile.
    latest: u64,
}

/// The "Mark unread" actions that keep each chat unread, the latest last.
pub type KeptUnread = std::collections::HashMap<ChatId, Vec<UnreadMark>>;

/// "Mark unread" from this message, as in Slack: the chat stays unread until the user comes back to
/// it. Shown at once, before Telemost answers, so that what happens meanwhile comes after it.
pub fn mark_unread(c: Ctx, m: &Message) {
    let m = m.clone();
    let op = UNREAD_OP.get() + 1;
    UNREAD_OP.set(op);
    let mut kept = c.kept_unread.get_untracked();
    c.snap.update(|s| mark_unread_in(s, &mut kept, &m, op));
    c.kept_unread.set(kept);
    if !c.live {
        return;
    }
    spawn_local(async move {
        let answer = bridge::mark_unread(&m.chat_id.0, m.ts, m.seq_no).await;
        let mut kept = c.kept_unread.get_untracked();
        match answer {
            Ok(()) => {
                unread_taken(&mut kept, &m.chat_id, op);
                // The line goes where the user put it, not where what was new as they opened the chat
                // started; a message with no number puts it nowhere, and the old line stays.
                if m.seq_no > 0 {
                    super::unread::forget_new(c, &(m.chat_id.clone(), m.thread_parent));
                }
            }
            Err(e) => {
                let deleted = super::snapshot::deleted_of(&m.chat_id);
                c.snap
                    .try_maybe_update(|s| (unread_refused(s, &mut kept, &m.chat_id, op, &deleted), ()));
                failed(c, tr().err_settings, e);
            }
        }
        c.kept_unread.set(kept);
    });
}

/// "Mark unread" number `op` from message `m`: its chat is unread from it on ([`apply::unread_from`]) and
/// kept so, with what it was before.
pub(super) fn mark_unread_in(s: &mut Snapshot, kept: &mut KeptUnread, m: &Message, op: u64) {
    let Some(ch) = s.chat(&m.chat_id) else {
        return;
    };
    let latest = feed_numbers(s, &m.chat_id).fold(ch.last_seq, u64::max);
    let mark = UnreadMark {
        op,
        unread: ch.unread,
        other_mentions: ch.other_mentions.clone(),
        personal_mentions: ch.personal_mentions.clone(),
        seen_seq: ch.seen_seq,
        seen_ts: ch.seen_ts,
        uncounted: ch.uncounted.clone(),
        latest,
    };
    kept.entry(m.chat_id.clone()).or_default().push(mark);
    apply::unread_from(s, m);
}

/// The numbers of the loaded feed messages of chat `chat`.
fn feed_numbers<'a>(s: &'a Snapshot, chat: &'a ChatId) -> impl Iterator<Item = u64> + 'a {
    s.messages
        .iter()
        .filter(move |m| &m.chat_id == chat && m.thread_parent.is_none())
        .map(|m| m.seq_no)
}

/// Telemost took "Mark unread" number `op` of chat `chat`: the ones before it can no longer be put
/// back.
pub(super) fn unread_taken(kept: &mut KeptUnread, chat: &ChatId, op: u64) {
    if let Some(marks) = kept.get_mut(chat)
        && let Some(i) = marks.iter().position(|k| k.op == op)
    {
        marks.drain(..i);
    }
}

/// Telemost refused "Mark unread" number `op` of chat `chat`. The latest one: the chat is put back
/// as it was before it, kept unread by the one before if any, with the messages that came meanwhile
/// counted as they came. An earlier one: the next takes its place, to be put back to what was
/// before both. Nothing if the user came back to the chat since. `deleted` are the numbers of the
/// chat's deleted messages. Returns whether the snapshot changed.
pub(super) fn unread_refused(s: &mut Snapshot, kept: &mut KeptUnread, chat: &ChatId, op: u64, deleted: &[u64]) -> bool {
    let Some(marks) = kept.get_mut(chat) else {
        return false;
    };
    let Some(i) = marks.iter().position(|k| k.op == op) else {
        return false;
    };
    let mark = marks.remove(i);
    if let Some(next) = marks.get_mut(i) {
        *next = UnreadMark { op: next.op, ..mark };
        return false;
    }
    if marks.is_empty() {
        kept.remove(chat);
    }
    // What came after it, as `apply::add_message` counted it.
    let came = s
        .messages
        .iter()
        .filter(|m| &m.chat_id == chat && m.thread_parent.is_none() && m.seq_no > mark.latest)
        .filter(|m| m.author != s.me && !m.is_ringing() && !deleted.contains(&m.seq_no));
    let (came, personal, others) = apply::unread_counts(s, came);
    let Some(ch) = s.chats.iter_mut().find(|ch| &ch.id == chat) else {
        return false;
    };
    ch.unread = mark.unread.saturating_add(came);
    (ch.personal_mentions, ch.other_mentions) = (mark.personal_mentions, mark.other_mentions);
    ch.personal_mentions.extend(personal);
    ch.other_mentions.extend(others);
    (ch.seen_seq, ch.seen_ts) = (mark.seen_seq, mark.seen_ts);
    ch.uncounted = mark.uncounted;
    // Not what was edited or deleted meanwhile.
    super::snapshot::recount_chat(s, chat, deleted);
    true
}

/// Pins a message in the chat or unpins it (`pin = false`).
pub fn pin_message(c: Ctx, m: &Message, pin: bool) {
    let m = m.clone();
    spawn_local(async move {
        let ts = pin.then_some(m.ts);
        if c.live
            && let Err(e) = bridge::pin_message(&m.chat_id.0, ts).await
        {
            return failed(c, tr().err_pin, e);
        }
        set_pinned(c, &m.chat_id, ts);
    });
}

pub(super) fn set_pinned(c: Ctx, chat: &ChatId, ts: Option<Timestamp>) {
    c.snap.update(|s| {
        if let Some(ch) = s.chats.iter_mut().find(|ch| &ch.id == chat) {
            ch.pinned = ts;
        }
    });
}

/// Forwards a message to another chat with a comment, its mentions by id as in any message. Into the chat on
/// screen it goes as one sent from the field: the feed goes to the bottom now, as it begins to go, and the
/// answer only adds the message, wherever the user has gone meanwhile.
pub fn forward(c: Ctx, m: Message, to: ChatId, text: String) -> impl Future<Output = Result<(), String>> {
    sent_aside(c, &to, None);
    forward_message(c, m, to, text)
}

/// What is forwarded where: the message, the chat it goes to and the comment as typed.
type ForwardKey = (ChatId, Timestamp, ChatId, String);

/// For how long after its last attempt the same forward is a retry of it (µs).
const FORWARD_RETRY: Timestamp = 10 * 60 * 1_000_000;

thread_local! {
    /// The forwards on their way or failed, with their payload id and when they were last tried: no answer
    /// in time may mean Telemost has it, and a retry with a new id would come twice (#145).
    static FORWARDS: RefCell<HashMap<ForwardKey, (String, Timestamp)>> = RefCell::new(HashMap::new());
}

/// The payload id forward `key` goes with at `now`: that of its attempt before, or a `new` one.
fn forward_id(key: &ForwardKey, now: Timestamp, new: impl FnOnce() -> String) -> String {
    FORWARDS.with_borrow_mut(|all| {
        all.retain(|_, (_, tried)| now.saturating_sub(*tried) < FORWARD_RETRY);
        let attempt = all.entry(key.clone()).or_insert_with(|| (new(), now));
        attempt.1 = now;
        attempt.0.clone()
    })
}

/// Forward `key` was answered at `now`: one that has gone is not to be retried.
fn forward_answered(key: &ForwardKey, now: Timestamp, gone: bool) {
    FORWARDS.with_borrow_mut(|all| {
        if gone {
            all.remove(key);
        } else if let Some((_, tried)) = all.get_mut(key) {
            *tried = now;
        }
    });
}

async fn forward_message(c: Ctx, m: Message, to: ChatId, text: String) -> Result<(), String> {
    let key = (m.chat_id.clone(), m.ts, to.clone(), text.trim().to_owned());
    let text = with_mention_ids(c, &text, &Picks::new());
    let me = c.snap.with_untracked(|s| s.me.clone());
    let author_name = c
        .snap
        .with_untracked(|s| s.user(&m.author).map(|u| u.display_name.clone()))
        .unwrap_or_default();
    let (ts, seq_no) = if c.live {
        let payload_id = forward_id(&key, now_mcs(), || {
            let id = format!("up-{:x}", super::random_u64());
            TextSend { id, part: 0 }.payload(0)
        });
        let sent = bridge::forward_message(&m, &to.0, &text, payload_id).await;
        forward_answered(&key, now_mcs(), sent.is_ok());
        let sent = sent?;
        (sent.ts, sent.seq_no)
    } else {
        (now_mcs(), 0)
    };
    // A reply is forwarded as itself, not as the message it answers.
    let original = if m.forwarded.is_empty() || m.reply_to().is_some() {
        vec![Forwarded {
            author: m.author.clone(),
            author_name,
            ts: m.ts,
            chat_id: Some(m.chat_id.clone()),
            text: m.text.clone(),
            attachments: m.attachments.clone(),
            quote: None,
            media: m.media.clone(),
            reply: false,
        }]
    } else {
        m.forwarded.clone()
    };
    let message = Message {
        chat_id: to,
        ts,
        author: me,
        text: text.trim().to_owned(),
        thread_parent: None,
        edited: false,
        important: false,
        reactions: vec![],
        thread: None,
        seq_no,
        attachments: vec![],
        forwarded: original,
        call: None,
        system: None,
        media: None,
        personal_mention: false,
        reads: None,
    };
    take_sent(c, message);
    Ok(())
}

/// The user sends a message from this window outside the queue, as it begins to go: one forwarded, or one an
/// agent wrote, sent from its dialog. To the feed of chat `chat`, or to its thread `thread`, on screen, it goes
/// as one sent from the field: that shows its latest messages and goes to the bottom. Not one an agent sends
/// by itself.
pub fn sent_aside(c: Ctx, chat: &ChatId, thread: Option<Timestamp>) {
    if show_latest_for(c, chat, thread) {
        c.sent_aside.update(|last| {
            let n = last.as_ref().map_or(1, |(.., n)| n + 1);
            *last = Some((chat.clone(), thread, n));
        });
    }
}

/// A message is sent from elsewhere than the field to the feed of chat `chat`, or to its thread `thread`:
/// if that is on screen, it shows its latest messages and gives up a jump on its way, for the message to
/// be seen at the bottom, as [`send`] does. Not one hidden, under a page of the Home view or another tab:
/// the user is not there to see it, and what they have open there stays. Returns whether it is on screen.
fn show_latest_for(c: Ctx, chat: &ChatId, thread: Option<Timestamp>) -> bool {
    let shown = super::chats::front(c).shows(chat, thread);
    if shown {
        super::dates::to_recent_for(c, chat, thread);
        super::threads::to_latest_for(c, chat, thread);
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::super::session::gone_at_startup;
    use super::*;

    /// Of two people of one name picked for one message, the second would take the place of the first.
    #[test]
    fn a_second_person_of_a_name_is_not_named() {
        let anna = |id: &str| User::named(UserId(id.repeat(16)), "Anna");
        let (one, two, bob) = (anna("a"), anna("b"), User::named(UserId("c".repeat(16)), "Bob"));
        let mut s = mostik_core::mock::demo(0);
        s.users = vec![one.clone(), two.clone(), bob];
        let picked = Picks::from([("Anna".to_owned(), one.id.clone())]);
        let another = |text, user| names_another(&s, text, &picked, user);
        assert!(another("@Anna , ", &two));
        assert!(!another("@Anna , ", &one));
        // Right after a mention of someone else.
        assert!(another("@Bob@Anna ", &two));
        // The first is not in the text any more, or it is another name.
        assert!(!another("hi ", &two));
        assert!(!another("@Annabel ", &two));
        assert!(!names_another(&s, "@Anna , ", &Picks::new(), &two));
    }

    /// The names in an editor left open mean the same people once its first edit is saved, though the message
    /// mentions the two of one name the other way round by then.
    #[test]
    fn an_edit_saved_leaves_the_names_in_the_editor_as_they_were() {
        let c = crate::ops::test_ctx();
        let [one, two] = ["1", "2"].map(|n| format!("{}-0000-4000-8000-{}", n.repeat(8), n.repeat(12)));
        let mut m = mostik_core::mock::demo(0).messages.remove(0);
        m.text = format!("@{one} @{two}");
        c.snap.update(|s| {
            s.users
                .extend([&one, &two].map(|id| User::named(UserId(id.clone()), "Anna")));
            s.messages = vec![m.clone()];
        });
        let base = EditBase::new(c, m, Picks::new());
        assert_eq!(base.shown, format!("@Anna @{two}"));
        c.snap.update(|s| s.messages[0].text = format!("@{two} @{one}"));
        let base = base.renewed(c);
        assert!(base.unchanged(&format!("@{two} @Anna")));
        let typed = format!("@{two} @Anna!");
        assert_eq!(with_mention_ids(c, &typed, &base.picked), format!("@{two} @{one}!"));
    }

    /// An editor built again while an edit of its message is on its way goes by the text that edit saved:
    /// going back to the text before it is a change to save.
    #[test]
    fn an_editor_built_while_an_edit_saves_goes_by_the_text_saved() {
        let c = crate::ops::test_ctx();
        let mut m = mostik_core::mock::demo(0).messages.remove(0);
        m.text = "X".into();
        c.snap.update(|s| s.messages = vec![m.clone()]);
        let base = EditBase::new(c, m.clone(), Picks::new());
        assert!(base.unchanged(" X "));
        assert_eq!(edit_text(c, &base), "X");
        // On its way: "Edit" opens an editor with the text being saved (#184).
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let before = Turn((m.chat_id.clone(), m.ts));
        CHANGING.with_borrow_mut(|all| all.insert(before.0.clone(), vec![]));
        let mut save = std::pin::pin!(edit(c, m.clone(), "Y".into(), Picks::new()));
        assert_eq!(save.as_mut().poll(&mut cx), std::task::Poll::Pending);
        assert_eq!(edit_text(c, &EditBase::new(c, m.clone(), Picks::new())), "Y");
        drop(before);
        assert_eq!(save.as_mut().poll(&mut cx), std::task::Poll::Ready(Ok(())));
        assert!(c.saving_edits.with_untracked(HashMap::is_empty));
        let base = base.renewed(c);
        assert!(base.unchanged("Y") && !base.unchanged("X"));
        assert_eq!(base.msg.text, "Y");
        // Deleted meanwhile: nothing newer to go by.
        c.snap.update(|s| s.messages.clear());
        assert!(base.renewed(c).unchanged("Y"));
    }

    /// The answer to a sending comes after its push, and after what was done with the message since: an edit stays,
    /// and one deleted does not come back.
    #[test]
    fn a_late_answer_to_a_sending_changes_nothing() {
        let c = crate::ops::test_ctx();
        let mut m = mostik_core::mock::demo(0).messages.remove(0);
        c.snap.update(|s| s.messages.clear());
        let texts = || {
            c.snap
                .with_untracked(|s| s.messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>())
        };
        m.text = "sent".into();
        take_sent(c, m.clone());
        assert_eq!(texts(), ["sent"]);
        c.snap.update(|s| s.messages[0].text = "edited".into());
        take_sent(c, m.clone());
        assert_eq!(texts(), ["edited"]);
        super::super::snapshot::remove(c, &m.chat_id, m.ts, None);
        take_sent(c, m);
        assert!(texts().is_empty());
    }

    /// "Retry" on a message that was not sent shows the latest messages of its feed or thread only where that
    /// is on screen, giving up a jump on its way there: not a feed under "Drafts & sent", whose jump goes on.
    /// A thread on screen beside that page shows its latest replies.
    #[test]
    fn a_retry_shows_the_latest_only_where_it_is_on_screen() {
        use super::super::dates::{begin, going};
        use super::super::thread_pages::{Stretch, ThreadPages};
        let c = crate::ops::test_ctx();
        let a = ChatId("a".into());
        c.current.set(a.clone());
        // A text of the feed and of each thread being sent already: a retry only joins its queue, and no task
        // starts here.
        c.sending.update(|busy| {
            busy.extend([None, Some(5), Some(6)].map(|thread| DraftKey::field(a.clone(), thread)));
        });
        let failed = |id: &str, thread| Outgoing {
            id: id.into(),
            chat: a.clone(),
            thread,
            failed: Some("offline".into()),
            ..outgoing()
        };
        c.view.set(crate::app::ViewMode::Drafts);
        c.outbox.set(vec![failed("feed", None)]);
        let token = begin(c);
        retry_upload(c, "feed");
        assert!(going(token));
        assert_eq!(
            on_their_way(&c.outbox.get_untracked(), None, &a, None),
            [("feed".to_owned(), false)]
        );
        c.view.set(crate::app::ViewMode::Home);
        c.outbox.set(vec![failed("again", None)]);
        retry_upload(c, "again");
        assert!(!going(token));
        // A thread beside "Drafts & sent", on an older stretch of its replies.
        c.view.set(crate::app::ViewMode::Drafts);
        c.panes.set(vec![crate::app::Pane::Thread(5)]);
        let mut pages = ThreadPages::default();
        pages.join(Stretch { from: 10, to: 20 });
        pages.join(Stretch { from: 40, to: 50 });
        pages.show(Some(15));
        let older = |thread: Timestamp| {
            c.thread_pages.update(|all| {
                all.insert((a.clone(), thread), pages.clone());
            })
        };
        let at_latest = |thread: Timestamp| {
            c.thread_pages
                .with_untracked(|all| all[&(a.clone(), thread)].at_latest())
        };
        older(5);
        older(6);
        c.outbox
            .set(vec![failed("other thread", Some(6)), failed("reply", Some(5))]);
        retry_upload(c, "other thread");
        assert!(!at_latest(6));
        retry_upload(c, "reply");
        assert!(at_latest(5));
    }

    /// A message forwarded to the feed on screen takes it to the bottom as it begins to go, before the answer:
    /// a jump on its way there is given up. One forwarded to another chat, or under "Drafts & sent", does not.
    #[test]
    fn a_forward_takes_the_feed_down_before_its_answer() {
        use super::super::dates::{begin, going};
        let c = crate::ops::test_ctx();
        let (a, b) = (ChatId("a".into()), ChatId("b".into()));
        c.current.set(a.clone());
        let m = mostik_core::mock::demo(0).messages.remove(0);
        let token = begin(c);
        let _elsewhere = forward(c, m.clone(), b.clone(), String::new());
        assert_eq!(c.sent_aside.get_untracked(), None);
        assert!(going(token));
        // Not polled: no answer yet.
        let _here = forward(c, m.clone(), a.clone(), String::new());
        assert_eq!(c.sent_aside.get_untracked(), Some((a.clone(), None, 1)));
        assert!(!going(token));
        c.view.set(crate::app::ViewMode::Drafts);
        let _hidden = forward(c, m, a.clone(), String::new());
        assert_eq!(c.sent_aside.get_untracked(), Some((a.clone(), None, 1)));
    }

    /// A message sent from an agent's dialog to the thread on screen takes it to the bottom; to a thread not on
    /// screen, or to another chat, it does not. Each one is one more where it goes.
    #[test]
    fn a_message_sent_aside_is_one_more_where_it_goes() {
        use crate::app::just_sent;
        let c = crate::ops::test_ctx();
        let (a, b) = (ChatId("a".into()), ChatId("b".into()));
        c.current.set(a.clone());
        c.panes.set(vec![crate::app::Pane::Thread(5)]);
        let thread = |aside: Option<&Aside>| (Some((a.clone(), 5)), on_their_way(&[], aside, &a, Some(5)));
        let feed = |aside: Option<&Aside>| (a.clone(), on_their_way(&[], aside, &a, None));
        sent_aside(c, &a, Some(6));
        sent_aside(c, &b, None);
        assert_eq!(c.sent_aside.get_untracked(), None);
        sent_aside(c, &a, Some(5));
        let first = c.sent_aside.get_untracked();
        assert_eq!(first, Some((a.clone(), Some(5), 1)));
        assert!(just_sent(&thread(None), &thread(first.as_ref())));
        assert!(!just_sent(&feed(None), &feed(first.as_ref())));
        // The next one to the same thread is one more again.
        sent_aside(c, &a, Some(5));
        let second = c.sent_aside.get_untracked();
        assert!(just_sent(&thread(first.as_ref()), &thread(second.as_ref())));
        sent_aside(c, &a, None);
        let third = c.sent_aside.get_untracked();
        assert!(just_sent(&feed(second.as_ref()), &feed(third.as_ref())));
        assert!(!just_sent(&thread(second.as_ref()), &thread(third.as_ref())));
        // And so is the next one to the same feed.
        sent_aside(c, &a, None);
        assert!(just_sent(
            &feed(third.as_ref()),
            &feed(c.sent_aside.get_untracked().as_ref())
        ));
    }

    /// A message sent to the feed open gives up a jump on its way there, to a date or a message, which
    /// would take the feed back up; not one in another chat's feed, nor for a reply in a thread.
    #[test]
    fn a_message_sent_gives_up_a_jump_on_its_way() {
        use super::super::dates::{begin, going, to_recent_for};
        let c = crate::ops::test_ctx();
        let (a, b) = (ChatId("a".into()), ChatId("b".into()));
        c.current.set(a.clone());
        let token = begin(c);
        to_recent_for(c, &b, None);
        to_recent_for(c, &a, Some(5));
        assert!(going(token));
        to_recent_for(c, &a, None);
        assert!(!going(token));
    }

    /// "Mark unread" keeps the chat unread whatever read marker of the user's comes (a late one of
    /// the read before it, one that does not say how far) until the user comes back to it. A refused
    /// one undoes only itself, and what came meanwhile stays unread.
    #[test]
    fn mark_unread_holds_until_the_user_comes_back() {
        use crate::ops::events::own_seen;
        let general = ChatId("general".into());
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        let message = |ts, seq_no| Message {
            chat_id: general.clone(),
            ts,
            author: UserId("anna".into()),
            text: String::new(),
            thread_parent: None,
            edited: false,
            important: false,
            reactions: vec![],
            thread: None,
            seq_no,
            attachments: vec![],
            forwarded: vec![],
            call: None,
            system: None,
            media: None,
            personal_mention: false,
            reads: None,
        };
        s.messages = vec![message(1000, 10), message(1100, 11), message(1200, 12)];
        if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == general) {
            (ch.unread, ch.last_seq, ch.seen_seq) = (0, 12, Some(12));
        }
        let state = |s: &Snapshot| s.chat(&general).map(|ch| (ch.unread, ch.seen_seq));
        let ops = |kept: &KeptUnread| kept.get(&general).map(|v| v.iter().map(|k| k.op).collect::<Vec<_>>());
        let mut kept = KeptUnread::new();
        // "Mark unread" from 11, which Telemost takes.
        mark_unread_in(&mut s, &mut kept, &message(1100, 11), 1);
        unread_taken(&mut kept, &general, 1);
        assert_eq!(state(&s), Some((2, Some(10))));
        // The marker of the read when the chat was opened comes late; one that says nothing.
        assert!(!own_seen(&mut s, &kept, &general, 12, 1200, &[]));
        assert!(!own_seen(&mut s, &kept, &general, 0, 0, &[]));
        assert_eq!(state(&s), Some((2, Some(10))));
        // Marked unread again from 12; 13 comes meanwhile; Telemost refuses it: the chat is as the
        // first one left it, kept unread by it, with 13 counted.
        mark_unread_in(&mut s, &mut kept, &message(1200, 12), 2);
        assert_eq!(state(&s), Some((1, Some(11))));
        assert!(apply::add_new(&mut s, &message(1300, 13), false, None));
        assert!(unread_refused(&mut s, &mut kept, &general, 2, &[]));
        assert_eq!((state(&s), ops(&kept)), (Some((3, Some(10))), Some(vec![1])));
        assert!(!own_seen(&mut s, &kept, &general, 13, 1300, &[]));
        // The user comes back (`chats::release_unread`): a read marker counts again.
        kept.remove(&general);
        assert!(own_seen(&mut s, &kept, &general, 13, 1300, &[]));
        assert_eq!(state(&s), Some((0, Some(13))));
        // From 11 and then from 12, both on their way; the first is refused: nothing changes yet,
        // and the second, refused too, puts back what was before both.
        mark_unread_in(&mut s, &mut kept, &message(1100, 11), 3);
        mark_unread_in(&mut s, &mut kept, &message(1200, 12), 4);
        assert!(!unread_refused(&mut s, &mut kept, &general, 3, &[]));
        assert_eq!((state(&s), ops(&kept)), (Some((2, Some(11))), Some(vec![4])));
        assert!(unread_refused(&mut s, &mut kept, &general, 4, &[]));
        assert_eq!((state(&s), ops(&kept)), (Some((0, Some(13))), None));
    }

    fn file(path: &str, size: u64, modified: u64) -> bridge::PendingFile {
        bridge::PendingFile {
            path: path.into(),
            source: None,
            name: path.rsplit('/').next().unwrap_or(path).into(),
            size,
            image: true,
            modified: Some(modified),
        }
    }

    fn outgoing() -> Outgoing {
        Outgoing {
            id: "one".into(),
            sticker: None,
            voice: None,
            text_part: Some(0),
            parts: ["same".into()].into(),
            chat: ChatId("c".into()),
            thread: Some(5),
            text: "same".into(),
            files: vec![],
            reply: None,
            failed: None,
            attempts: 1,
            ts: 1,
            options: bridge::SendOptions::default(),
            picked: Picks::new(),
            invite: None,
            captioned: false,
        }
    }

    #[test]
    fn sticker_takes_only_its_fields_reply_after_rechecking_the_destination_and_switches() {
        let c = crate::ops::test_ctx();
        let chat = ChatId("dev".into());
        c.snap.set(mostik_core::mock::demo(0));
        c.current.set(chat.clone());
        c.panes.set(vec![crate::app::Pane::Thread(5)]);
        let key = DraftKey::Thread(chat.clone(), 5);
        let other = DraftKey::Chat(chat.clone());
        let reply = ReplyTarget {
            msg: c.snap.with_untracked(|s| s.messages[0].clone()),
            quote: Some("quote".into()),
        };
        let draft = drafts::Draft {
            text: "draft".into(),
            caret: Some(2),
            reply: Some(reply.clone()),
            ..Default::default()
        };
        drafts::put(c, &key, draft.clone());
        drafts::put(c, &other, draft.clone());
        c.pending_files.update(|all| {
            all.insert((chat.clone(), Some(5)), vec![file("test.jpg", 10, 1)]);
        });
        let prepare = || {
            prepare_sticker(
                c,
                &key,
                Sticker {
                    id: "st/1".into(),
                    set_id: "p".into(),
                },
                "id".into(),
                1,
            )
        };
        c.panes.set(vec![crate::app::Pane::Thread(6)]);
        assert!(prepare().is_none());
        c.panes.set(vec![crate::app::Pane::Thread(5)]);
        drafts::change_options(c, &key, |o| o.silent = true);
        assert!(prepare().is_none());
        drafts::change_options(c, &key, |o| o.silent = false);
        assert_eq!(drafts::get(c, &key), draft);
        let out = prepare().unwrap();
        assert_eq!(out.reply, Some(reply));
        assert_eq!(out.key(), key);
        assert!(out.files.is_empty() && out.text.is_empty());
        assert_eq!(drafts::get(c, &other), draft);
        assert_eq!(drafts::get(c, &key), drafts::Draft { reply: None, ..draft });
        assert!(has_attachments(c, &chat, Some(5)));
        assert!(prepare().unwrap().reply.is_none());
    }

    #[test]
    fn sticker_history_in_the_feed_confirms_it_on_its_way_a_mere_check_only_when_failed() {
        let c = crate::ops::test_ctx();
        crate::storage::forget_account();
        let item = Sticker {
            id: "st/1".into(),
            set_id: "p".into(),
        };
        let out = Outgoing::sticker("one".into(), 1, ChatId("dev".into()), None, item.clone(), None);
        let key = out.key();
        let payload = out.text_send().unwrap().payload(0);
        c.outbox.set(vec![out]);
        assert!(super::super::stickers::recent(c).is_empty());
        confirm_failed(c, &key, std::slice::from_ref(&payload));
        assert_eq!(c.outbox.with_untracked(Vec::len), 1);
        c.outbox.update(|o| o[0].failed = Some("timeout".into()));
        confirm_failed(c, &key, std::slice::from_ref(&payload));
        assert!(c.outbox.with_untracked(Vec::is_empty));
        // A page going into the feed confirms one still on its way.
        c.outbox.set(vec![Outgoing::sticker(
            "two".into(),
            2,
            ChatId("dev".into()),
            None,
            item.clone(),
            None,
        )]);
        let second = c.outbox.with_untracked(|o| o[0].text_send().unwrap().payload(0));
        confirm_found(c, &key, std::slice::from_ref(&second));
        assert!(c.outbox.with_untracked(Vec::is_empty));
        acknowledge(c, &key, &payload);
        assert_eq!(super::super::stickers::recent(c), [item]);
        crate::storage::forget_account();
    }

    #[test]
    fn sticker_survives_restart_retry_and_confirmation_without_becoming_text() {
        let mut rows = Vec::new();
        let mut busy = HashSet::new();
        let item = Sticker {
            id: "st/1".into(),
            set_id: "pack".into(),
        };
        let mut first = Outgoing::sticker("one".into(), 1, ChatId("c".into()), Some(5), item.clone(), None);
        first.prepare_parts(|_| panic!(), || panic!());
        let key = enqueue_text(&mut rows, &mut busy, first).unwrap();
        let payload = next_text(&rows, &key).unwrap().1.payload(0);
        let second = Outgoing::sticker("two".into(), 2, ChatId("c".into()), Some(5), item, None);
        assert!(enqueue_text(&mut rows, &mut busy, second).is_none());
        let json = serde_json::to_string(&Outgoing::saved_texts(&rows)).unwrap();
        let mut restored: Vec<Outgoing> = serde_json::from_str(&json).unwrap();
        for row in &mut restored {
            row.recover();
        }
        assert!(next_text(&restored, &key).is_none());
        let mut retry = take_failed(&mut restored, "one").unwrap();
        assert_eq!(retry.draft_preview().as_deref(), Some(tr().sticker));
        assert!(!retry.can_restore(&Default::default(), false));
        retry.failed = None;
        restored.push(retry);
        assert_eq!(next_text(&restored, &key).unwrap().1.payload(0), payload);
        assert_eq!(
            restored[1].found_in(std::slice::from_ref(&payload)),
            Some(payload.clone())
        );
        for _ in 0..2 {
            assert_eq!(confirm_pending(&mut restored, &key, &payload, |_| panic!()), None);
        }
        assert_eq!(restored.len(), 1);
        assert_ne!(restored[0].text_send().unwrap().payload(0), payload);
        let legacy = serde_json::to_string(&outgoing()).unwrap();
        assert!(!legacy.contains("sticker"));
        assert_eq!(serde_json::from_str::<Outgoing>(&legacy).unwrap(), outgoing());
    }

    /// An invitation to a call goes as it is, in one part: a link with `@Name` in it is not made a
    /// mention. It leaves the queue with its call and is never kept for after a restart; the other
    /// messages stay and are kept.
    #[test]
    fn an_invitation_goes_as_it_is_and_leaves_with_its_call() {
        let c = crate::ops::test_ctx();
        let tag = super::super::calls::InviteTag {
            call: 1,
            era: 0,
            me: UserId("me".into()),
            to: UserId("ivan".into()),
            name: "Ivan".into(),
            batch: 1,
        };
        let text = "Join the call: https://telemost.yandex.ru/j/1?ref=@Ivan".to_owned();
        let mut invite = invitation("inv".into(), 2, ChatId("me_ivan".into()), text.clone(), tag);
        invite.prepare_parts(
            |t| t.replace("@Ivan", "@<guid>"),
            || mostik_core::mock::demo(0).mention_names(),
        );
        assert_eq!(invite.parts, [text]);
        let plain = Outgoing {
            text_part: Some(0),
            ..outgoing()
        };
        c.outbox.set(vec![invite.clone(), plain.clone()]);
        assert_eq!(
            Outgoing::saved_texts(&c.outbox.get_untracked()),
            std::slice::from_ref(&plain)
        );
        drop_invitations(c);
        assert_eq!(c.outbox.get_untracked(), [plain]);
    }

    /// What goes from this window to a feed or a thread is told by chat and thread, without invitations:
    /// one more takes them to the bottom, and so does one sent again with the same id after it failed.
    #[test]
    fn what_goes_to_a_feed_or_thread_is_told_by_both() {
        use crate::app::just_sent;
        let (a, b) = (ChatId("a".into()), ChatId("b".into()));
        let to = |id: &str, chat: &ChatId, thread: Option<Timestamp>| Outgoing {
            id: id.into(),
            chat: chat.clone(),
            thread,
            ..outgoing()
        };
        let invite = Outgoing {
            chat: a.clone(),
            ..invite_to("ivan")
        };
        let mut outbox = vec![
            to("feed", &a, None),
            invite,
            to("other chat", &b, None),
            to("reply", &a, Some(5)),
            to("same time elsewhere", &b, Some(5)),
            to("other thread", &a, Some(6)),
        ];
        let ids = |list: Vec<(String, bool)>| list.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids(on_their_way(&outbox, None, &a, None)), ["feed"]);
        assert_eq!(ids(on_their_way(&outbox, None, &a, Some(5))), ["reply"]);
        assert_eq!(ids(on_their_way(&outbox, None, &b, Some(5))), ["same time elsewhere"]);
        // The invitation is not one more for the feed.
        let feed = |o: &[Outgoing]| (a.clone(), on_their_way(o, None, &a, None));
        let before = feed(&outbox);
        outbox.push(Outgoing {
            chat: a.clone(),
            ..invite_to("anna")
        });
        assert!(!just_sent(&before, &feed(&outbox)));
        // Failed, then sent again with the same id ("Retry").
        outbox[0].failed = Some("offline".into());
        let failed = feed(&outbox);
        assert!(!just_sent(&before, &failed));
        outbox[0].failed = None;
        assert!(just_sent(&failed, &feed(&outbox)));
        // A reply to another thread, or to the same time in another chat, is not one more here.
        let thread = |o: &[Outgoing]| (Some((a.clone(), 5)), on_their_way(o, None, &a, Some(5)));
        let before = thread(&outbox);
        outbox.push(to("later elsewhere", &b, Some(5)));
        outbox.push(to("later other thread", &a, Some(6)));
        assert!(!just_sent(&before, &thread(&outbox)));
        outbox.push(to("later reply", &a, Some(5)));
        assert!(just_sent(&before, &thread(&outbox)));
    }

    fn invite_to(to: &str) -> Outgoing {
        let tag = super::super::calls::InviteTag {
            call: 1,
            era: 0,
            me: UserId("me".into()),
            to: UserId(to.into()),
            name: to.to_uppercase(),
            batch: 77,
        };
        let text = "Join the call: https://telemost.yandex.ru/j/1".to_owned();
        invitation(format!("inv-{to}"), 2, ChatId(format!("me_{to}")), text, tag)
    }

    /// An invitation the queue could not send leaves it, and is said by name: neither the field of
    /// its chat nor a row with "Retry" keeps it, so nothing sends it after its call.
    #[test]
    fn a_failed_invitation_is_said_and_kept_nowhere() {
        let c = crate::ops::test_ctx();
        let invite = invite_to("ivan");
        let key = invite.key();
        c.outbox.set(vec![invite.clone()]);
        fail_text(c, &key, &invite, "chat_write_forbidden".into());
        assert!(c.outbox.get_untracked().is_empty());
        assert!(c.drafts.with_untracked(|d| !d.contains_key(&key)));
        let shown = c.error.get_untracked().unwrap();
        assert!(shown.contains("IVAN"), "{shown}");
        // So also when the field of the chat has a text of its own: it stays as it was.
        let invite = invite_to("maria");
        let key = invite.key();
        c.drafts.update(|d| {
            d.insert(
                key.clone(),
                drafts::Draft {
                    text: "hello".into(),
                    ..Default::default()
                },
            );
        });
        c.outbox.set(vec![invite.clone()]);
        fail_text(c, &key, &invite, "offline".into());
        assert!(c.outbox.get_untracked().is_empty());
        assert_eq!(drafts::get(c, &key).text, "hello");
    }

    /// The call over: an invitation being sent stays to say how it went, the others leave.
    #[test]
    fn an_invitation_on_its_way_outlasts_its_call() {
        let c = crate::ops::test_ctx();
        let (going, waiting) = (invite_to("ivan"), invite_to("maria"));
        c.outbox.set(vec![going.clone(), waiting]);
        STARTED.with_borrow_mut(|s| s.insert(going.id.clone()));
        drop_invitations(c);
        STARTED.with_borrow_mut(|s| s.remove(&going.id));
        assert_eq!(c.outbox.get_untracked(), std::slice::from_ref(&going));
        let payload = going.text_send().unwrap().payload(0);
        acknowledge(c, &going.key(), &payload);
        assert!(c.outbox.get_untracked().is_empty());
    }

    /// Two people of one name picked in two drafts: each text mentions its own, after a failure and
    /// a restart too. A name picked nowhere goes to its only bearer, or stays text.
    #[test]
    fn a_mention_goes_to_the_person_picked_in_its_own_text() {
        let mut s = mostik_core::mock::demo(1_794_300_000_000_000);
        let (one, two, only) = ("a".repeat(16), "b".repeat(16), "c".repeat(16));
        for (id, name) in [(&one, "Alex Smith"), (&two, "Alex Smith"), (&only, "Kim Only")] {
            s.users.push(User::named(UserId(id.clone()), name));
        }
        let wire = |picked: &Picks| markup::names_to_ids("@Alex Smith, @Kim Only", &mention_targets(&s, picked));
        for id in [&one, &two] {
            let mut out = outgoing();
            out.picked = [("Alex Smith".to_owned(), UserId(id.clone()))].into();
            out.failed = Some("offline".into());
            let saved = serde_json::to_string(&Outgoing::saved_texts(&[out])).unwrap();
            let loaded = serde_json::from_str::<Vec<Outgoing>>(&saved).unwrap().remove(0);
            assert_eq!(wire(&loaded.picked), format!("@{id}, @{only}"));
            assert_eq!(
                wire(&loaded.into_draft("same".into()).picked),
                format!("@{id}, @{only}")
            );
        }
        assert_eq!(wire(&Picks::new()), format!("@Alex Smith, @{only}"));
        // Typed, "@all" is everyone also with a person called so; picked, it is that person.
        s.users.push(User::named(UserId(one.clone()), "all"));
        let all = |picked: &Picks| markup::names_to_ids("@all", &mention_targets(&s, picked));
        assert_eq!(all(&Picks::new()), "@all");
        assert_eq!(
            all(&[("all".to_owned(), UserId(one.clone()))].into()),
            format!("@{one}")
        );
    }

    #[test]
    fn attaching_in_several_batches_respects_the_message_limit() {
        let limit = mostik_ipc::ATTACHMENTS_PER_MESSAGE;
        let mut list = (0..limit - 1).map(|i| file(&format!("{i}"), 1, 0)).collect();
        let added = vec![file("fits", 1, 0), file("extra", 1, 0)];
        assert_eq!(add_files(&mut list, added), (vec!["extra".into()], true));
        assert_eq!(list.len(), limit);
    }

    #[test]
    fn reselecting_a_file_replaces_and_releases_the_old_approval() {
        let mut old = file("old-handle", 1, 0);
        old.source = Some("/tmp/report.png".into());
        let mut new = file("new-handle", 2, 1);
        new.source.clone_from(&old.source);
        let mut list = vec![old, file("pasted", 1, 0)];
        assert_eq!(
            add_files(&mut list, vec![new.clone()]),
            (vec!["old-handle".to_owned()], false)
        );
        assert_eq!(list, vec![new, file("pasted", 1, 0)]);
    }

    /// A text left to send, with no one named in it.
    fn as_it_was(text: &str) -> (String, Picks) {
        (text.to_owned(), Picks::new())
    }

    #[test]
    fn one_text_worker_per_place_keeps_parts_in_order_and_retries_at_the_end() {
        let mut first = outgoing();
        first.parts = ["first".into(), "tail".into()].into();
        let mut rows = Vec::new();
        let mut busy = HashSet::new();
        let key = enqueue_text(&mut rows, &mut busy, first).unwrap();
        let mut second = outgoing();
        second.id = "two".into();
        assert_eq!(enqueue_text(&mut rows, &mut busy, second), None);
        let mut chat = outgoing();
        chat.thread = None;
        chat.id = "three".into();
        let other = enqueue_text(&mut rows, &mut busy, chat).unwrap();
        let mut elsewhere = outgoing();
        elsewhere.chat = ChatId("different".into());
        elsewhere.id = "four".into();
        let elsewhere = enqueue_text(&mut rows, &mut busy, elsewhere).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(next_text(&rows, &other).unwrap().1.id, "three");
        assert_eq!(next_text(&rows, &elsewhere).unwrap().1.id, "four");
        let (_, send) = next_text(&rows, &key).unwrap();
        assert_eq!(send.id, "one");
        assert_eq!(send.part, 0);
        assert_eq!(confirm_pending(&mut rows, &key, &send.payload(0), as_it_was), None);
        let (_, tail) = next_text(&rows, &key).unwrap();
        assert_eq!(tail.id, "one");
        assert_eq!(tail.part, 1);
        rows[0].failed = Some("offline".into());
        assert_eq!(next_text(&rows, &key).unwrap().1.id, "two");
        let mut retry = take_failed(&mut rows, "one").unwrap();
        retry.failed = None;
        assert_eq!(enqueue_text(&mut rows, &mut busy, retry), None);
        assert_eq!(next_text(&rows, &key).unwrap().1.id, "two");
        take_pending(&mut rows, "two").unwrap();
        assert_eq!(next_text(&rows, &key).unwrap().1, tail);
        take_pending(&mut rows, "one").unwrap();
        assert!(next_text(&rows, &key).is_none());
        busy.remove(&key);
        assert!(busy.contains(&other) && busy.contains(&elsewhere));
        assert_eq!(enqueue_text(&mut rows, &mut busy, outgoing()), Some(key));
    }

    fn video() -> OutFile {
        OutFile {
            file: bridge::PendingFile {
                image: false,
                ..file("video.mp4", 500_000_000, 0)
            },
            sent: 1,
            cancelled: false,
        }
    }

    #[test]
    fn a_running_upload_does_not_hold_up_text_in_its_chat_or_thread() {
        for thread in [None, Some(5)] {
            let mut upload = outgoing();
            upload.thread = thread;
            upload.text_part = None;
            upload.parts.clear();
            upload.files.push(video());
            let mut rows = vec![upload.clone()];
            let mut text = outgoing();
            text.id = "two".into();
            text.thread = thread;
            let key = enqueue_text(&mut rows, &mut HashSet::new(), text).unwrap();
            let (_, send) = next_text(&rows, &key).unwrap();
            assert_eq!(send.id, "two");
            assert_eq!(confirm_pending(&mut rows, &key, &send.payload(0), as_it_was), None);
            assert!(next_text(&rows, &key).is_none());
            assert_eq!(rows, [upload]);
        }
    }

    #[test]
    fn reply_hands_off_files_once_and_releases_the_next_text() {
        let mut reply = outgoing();
        reply.parts = ["reply".into(), "tail".into()].into();
        reply.files.push(video());
        let key = reply.key();
        let send = reply.text_send().unwrap();
        let mut second = outgoing();
        second.id = "two".into();
        let mut rows = vec![reply, second];
        assert_eq!(confirm_pending(&mut rows, &key, &send.payload(0), as_it_was), None);
        assert_eq!(next_text(&rows, &key).unwrap().1.id, "one");
        let mut timed_out = rows.clone();
        let last = send.payload(1);
        assert_eq!(
            confirm_pending(&mut rows, &key, &last, as_it_was).as_deref(),
            Some("one")
        );
        assert_eq!(confirm_pending(&mut rows, &key, &last, as_it_was), None);
        assert!(rows[0].text.is_empty() && rows[0].text_part.is_none() && rows[0].options.follows);
        assert_eq!(rows[0].files, [video()]);
        assert_eq!(next_text(&rows, &key).unwrap().1.id, "two");

        timed_out[0].failed = Some("timeout".into());
        assert_eq!(confirm_pending(&mut timed_out, &key, &last, as_it_was), None);
        let retry = take_failed(&mut timed_out, "one").unwrap();
        assert!(retry.text_part.is_none() && retry.text.is_empty());
        assert_eq!(retry.files, [video()]);
    }

    #[test]
    fn retry_after_a_blank_line_keeps_exact_payloads_through_restart_and_restore() {
        let mut out = outgoing();
        out.parts.clear();
        let b = "b".repeat(3000);
        out.text = format!(
            "{}\n\n{b}\n\n{}\n{}\n{}",
            "a".repeat(3200),
            "c".repeat(500),
            "d".repeat(500),
            "e".repeat(2200)
        );
        out.prepare_parts(str::to_owned, Default::default);
        let original = out.parts.clone();
        assert_eq!(original[1], b);
        let key = out.key();
        let send = out.text_send().unwrap();
        let mut rows = vec![out];
        confirm_pending(&mut rows, &key, &send.payload(0), as_it_was);
        // Joining for display loses a blank line and would move the next split.
        let again = split::split_long(&rows[0].text, split::MESSAGE_LIMIT, &Default::default());
        assert_ne!(again[0], b);
        let mut saved: Vec<Outgoing> =
            serde_json::from_str(&serde_json::to_string(&Outgoing::saved_texts(&rows)).unwrap()).unwrap();
        let mut remaining = saved.remove(0);
        remaining.recover();
        remaining.prepare_parts(|_| panic!("retry re-resolved mentions"), || panic!("retry split text"));
        let shown = remaining.text.clone();
        let draft = remaining.into_draft(shown);
        let loaded: drafts::Draft = serde_json::from_str(&serde_json::to_string(&draft).unwrap()).unwrap();
        let retry = loaded.retry.unwrap();
        assert_eq!(retry.parts.len(), original.len() - 1);
        for (i, part) in retry.parts.iter().enumerate() {
            assert_eq!(part, &original[i + 1]);
            assert_eq!(retry.send.payload(i), send.payload(i + 1));
        }
    }

    #[test]
    fn splitting_a_send_preserves_the_total_limit() {
        let mut out = outgoing();
        out.parts.clear();
        out.prepare_parts(|_| "a".repeat(split::TEXT_MAX + 1), Default::default);
        assert!(out.parts.is_empty());
    }

    #[test]
    fn echo_before_answer_confirms_only_the_matching_part_once() {
        let mut out = outgoing();
        out.parts = ["first".into(), "second".into()].into();
        let key = out.key();
        let send = out.text_send().unwrap();
        let mut other = outgoing();
        other.id = "other".into();
        let mut rows = vec![out.clone(), other.clone()];
        confirm_pending(
            &mut rows,
            &DraftKey::Chat(out.chat.clone()),
            &send.payload(0),
            as_it_was,
        );
        confirm_pending(&mut rows, &key, &send.payload(1), as_it_was);
        assert_eq!(rows[0], out);
        for _ in 0..2 {
            confirm_pending(&mut rows, &key, &send.payload(0), as_it_was);
            assert_eq!(rows[0].text, "second");
            assert!(!rows.iter().any(|m| m.matches(&key, &send.payload(0))));
        }
        confirm_pending(&mut rows, &key, &send.payload(1), as_it_was);
        assert_eq!(rows, [other]);
    }

    /// The parts of a long message may name two people of one name: once the first part is confirmed, the text left,
    /// in the outbox or back in the field, names whom its own parts do.
    #[test]
    fn the_text_left_names_the_person_of_its_own_part() {
        let anna = |id: &str| Picks::from([("Anna".to_owned(), UserId(id.into()))]);
        let named = |part: &str| ("@Anna".to_owned(), anna(part.trim_start_matches('@')));
        let mut out = outgoing();
        out.parts = ["@one".into(), "@two".into()].into();
        out.picked = anna("one");
        let key = out.key();
        let sent = out.text_send().unwrap().payload(0);
        let mut rows = vec![out.clone()];
        confirm_pending(&mut rows, &key, &sent, named);
        assert_eq!((rows[0].text.as_str(), &rows[0].picked), ("@Anna", &anna("two")));
        let mut drafts = drafts::Drafts::from([(key.clone(), out.into_draft("@Anna\n@Anna".into()))]);
        confirm_restored(&mut drafts, &key, &sent, named);
        assert_eq!(
            (drafts[&key].text.as_str(), &drafts[&key].picked),
            ("@Anna", &anna("two"))
        );
    }

    #[test]
    fn late_echo_after_timeout_updates_only_an_unchanged_retry() {
        let mut out = outgoing();
        out.parts = ["first".into(), "second".into()].into();
        let key = out.key();
        let send = out.text_send().unwrap();
        let mut drafts = drafts::Drafts::from([(key.clone(), out.into_draft("first\nsecond".into()))]);
        confirm_restored(&mut drafts, &key, &send.payload(0), as_it_was);
        assert_eq!(drafts[&key].text, "second");
        let mut edited = drafts.clone();
        edited.insert(
            key.clone(),
            drafts::Draft {
                text: "new".into(),
                ..Default::default()
            },
        );
        confirm_restored(&mut edited, &key, &send.payload(1), as_it_was);
        assert_eq!(edited[&key].text, "new");
        confirm_restored(&mut drafts, &key, &send.payload(1), as_it_was);
        assert!(drafts.is_empty());
    }

    /// The failed text has come after all, but the user has changed it since: theirs stays, as a message of its
    /// own.
    #[test]
    fn a_late_echo_leaves_a_text_changed_since() {
        let c = crate::ops::test_ctx();
        let out = outgoing();
        let (key, payload) = (out.key(), out.text_send().unwrap().payload(0));
        drafts::put(c, &key, out.into_draft("same".into()));
        drafts::set_text(c, &key, "same, but longer", None);
        acknowledge(c, &key, &payload);
        let left = drafts::get(c, &key);
        assert_eq!((left.text.as_str(), left.retry), ("same, but longer", None));
    }

    /// What Mostik does not know to have come is looked for in the history: found, it is confirmed part by part;
    /// what is not there stays (#145).
    #[test]
    fn a_text_found_in_the_history_is_no_longer_unsent() {
        let c = crate::ops::test_ctx();
        let failed = |id: &str, ts| Outgoing {
            id: id.into(),
            ts,
            failed: Some(super::super::DELIVERY_UNKNOWN.into()),
            ..outgoing()
        };
        let long = Outgoing {
            parts: ["first".into(), "second".into(), "third".into()].into(),
            ..failed("long", 30)
        };
        let payload = |id: &str, part| TextSend { id: id.into(), part }.payload(0);
        let going = Outgoing {
            failed: None,
            ..failed("going", 10)
        };
        let rows = vec![failed("came", 40), long, failed("lost", 50), going.clone()];
        let key = going.key();
        c.outbox.set(rows);
        let elsewhere = DraftKey::Chat(ChatId("d".into()));
        drafts::put(c, &elsewhere, failed("back", 60).into_draft("same".into()));
        // Asked for from the first one failed on; when the one in the field went is not known.
        assert_eq!(
            unconfirmed(c),
            [(key.clone(), Some(30)), (elsewhere.clone(), None)].into()
        );
        // The latest first, as a page may have them.
        let page = [
            payload("back", 0),
            payload("long", 1),
            payload("long", 0),
            payload("came", 0),
        ];
        confirm_found(c, &key, &page);
        let left: Vec<_> = c
            .outbox
            .with_untracked(|o| o.iter().map(|m| (m.id.clone(), m.text.clone())).collect());
        let row = |id: &str, text: &str| (id.to_owned(), text.to_owned());
        assert_eq!(left, [row("long", "third"), row("lost", "same"), row("going", "same")]);
        assert!(!drafts::get(c, &elsewhere).is_empty());
        confirm_found(c, &elsewhere, &page);
        assert!(drafts::get(c, &elsewhere).is_empty());
    }

    /// The history is looked through from the send on, a few pages at most, and then its latest page; not past its
    /// end, nor over again.
    #[test]
    fn an_unsent_text_is_looked_for_between_its_send_and_the_latest_page() {
        use bridge::Page::{After, Latest};
        let page = |more, newest| bridge::HistoryPage {
            messages: vec![],
            users: vec![],
            more,
            oldest: None,
            newest,
            peer_seen: 0,
            replies: None,
            deleted: vec![],
            sent: vec![],
        };
        let mut asked = vec![After(10)];
        while let Some(next) = look_on(
            asked[asked.len() - 1],
            &page(true, Some(10 * (asked.len() as Timestamp + 1))),
            asked.len(),
        ) {
            asked.push(next);
        }
        assert_eq!(asked, [After(10), After(20), After(30), After(40), After(50), Latest]);
        assert_eq!(look_on(After(10), &page(false, Some(20)), 1), None);
        assert_eq!(look_on(After(10), &page(true, Some(10)), 1), Some(Latest));
    }

    /// A failed row goes back into its field by "Edit text", with its ids: only into an empty one.
    #[test]
    fn a_failed_text_goes_back_into_an_empty_field() {
        let c = crate::ops::test_ctx();
        let failed = Outgoing {
            failed: Some(super::super::FILES_NOT_KEPT.into()),
            attempts: 2,
            ..outgoing()
        };
        let (key, send) = (failed.key(), failed.text_send());
        c.outbox.set(vec![failed]);
        drafts::set_text(c, &key, "other", None);
        edit_failed(c, "one");
        assert_eq!(drafts::get(c, &key).text, "other");
        assert_eq!(c.outbox.with_untracked(Vec::len), 1);
        drafts::set_text(c, &key, "", None);
        edit_failed(c, "one");
        let draft = drafts::get(c, &key);
        assert_eq!(draft.text, "same");
        assert_eq!(draft.same_retry().map(|r| r.send.clone()), send);
        assert!(c.outbox.with_untracked(Vec::is_empty));
    }

    /// A text kept without its files may have come with them, as the caption of the images or by itself. The
    /// rest of one that went in part has ids of its own: under the old ones it would pass for what went.
    #[test]
    fn a_text_kept_without_its_files_is_known_by_what_the_backend_sent() {
        let upload = Outgoing {
            text_part: None,
            parts: VecDeque::new(),
            files: vec![video()],
            ..outgoing()
        };
        let kept = |m: &Outgoing| Outgoing::saved_texts(std::slice::from_ref(m)).remove(0);
        let text = TextSend {
            id: "one".into(),
            part: 0,
        };
        let own = Some(text.payload(0));
        let row = kept(&upload);
        assert_eq!(row.found_in(&[mostik_ipc::cmd::gallery_payload("one")]), own);
        assert_eq!(row.found_in(&[text.payload(0)]), own);
        assert_eq!(row.found_in(&[text.payload(1)]), None);
        let mut rest = upload.clone();
        rest.options.follows = true;
        let long = Outgoing {
            text: "a".repeat(split::MESSAGE_LIMIT + 1),
            ..upload
        };
        for m in [rest, long] {
            let row = kept(&m);
            let sent = [mostik_ipc::cmd::gallery_payload("one"), text.payload(0)];
            assert_eq!(row.found_in(&sent), None);
            assert_ne!(row.text_send().unwrap().payload(0), text.payload(0));
        }
    }

    #[test]
    fn forgotten_chats_and_threads_leave_no_saved_text_or_quoted_copy() {
        let mut thread = outgoing();
        thread.failed = Some("offline".into());
        let mut reply = thread.clone();
        reply.thread = None;
        reply.id = "reply".into();
        let mut msg = mostik_core::mock::demo(1_794_300_000_000_000).messages.remove(0);
        msg.chat_id = thread.chat.clone();
        msg.ts = 5;
        reply.reply = Some(ReplyTarget { msg, quote: None });
        let mut other = thread.clone();
        other.id = "other".into();
        other.chat = ChatId("known".into());
        let mut rows = vec![thread.clone(), reply, other.clone()];
        assert_eq!(
            prune_outbox(&mut rows, |id, parent| *id == thread.chat && parent == Some(5)),
            [thread.clone()]
        );
        assert!(rows[0].reply.is_none());
        assert_eq!(rows[0].text, "same");
        rows.push(thread.clone());
        let mut boot = rows.clone();
        assert_eq!(prune_outbox(&mut rows, |id, _| *id == thread.chat).len(), 2);
        let known = HashSet::from([&other.chat]);
        prune_outbox(&mut boot, |id, _| gone_at_startup(id, &known));
        assert_eq!(boot, rows);
        assert_eq!(Outgoing::saved_texts(&rows), [other]);
    }

    #[test]
    fn startup_preserves_personal_drafts_and_failed_texts_missing_from_history() {
        let group = ChatId("0/0/known".into());
        let known = HashSet::from([&group]);
        let gone = |id: &ChatId| gone_at_startup(id, &known);
        let mut drafts = drafts::Drafts::new();
        let mut rows = Vec::new();
        for id in ["me_peer", "me_me", "0/0/known", "0/0/left", "1/2/left"] {
            let mut out = outgoing();
            out.id = id.into();
            out.chat = ChatId(id.into());
            out.thread = None;
            out.failed = Some("offline".into());
            drafts.insert(out.key(), out.clone().into_draft("new text".into()));
            rows.push(out);
        }
        drafts.retain(|k, _| !gone(k.chat()));
        prune_outbox(&mut rows, |id, _| gone(id));
        let saved = Outgoing::saved_texts(&rows);
        assert_eq!(
            saved.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["me_peer", "me_me", "0/0/known"]
        );
        assert_eq!(drafts.len(), saved.len());
        for out in saved {
            assert_eq!(drafts[&out.key()].text, "new text");
        }
        // Explicit removal is independent of the startup list.
        assert_eq!(prune_outbox(&mut rows, |id, _| id.0 == "me_peer").len(), 1);
    }

    #[test]
    fn concurrent_text_answers_remove_only_their_own_pending_row() {
        let first = outgoing();
        let mut second = first.clone();
        second.id = "two".into();
        let mut pending = vec![first.clone(), second.clone()];
        assert_eq!(take_pending(&mut pending, "two"), Some(second));
        assert_eq!(take_pending(&mut pending, "two"), None);
        assert_eq!(pending, std::slice::from_ref(&first));
        assert_eq!(take_pending(&mut pending, "one"), Some(first));
        assert!(pending.is_empty());
    }

    #[test]
    fn recovery_keeps_failed_and_interrupted_texts_separate_from_files() {
        let mut failed = outgoing();
        failed.failed = Some("offline".into());
        failed.options.important = true;
        failed.reply = Some(ReplyTarget {
            msg: mostik_core::mock::demo(1_794_300_000_000_000).messages.remove(0),
            quote: Some("quote".into()),
        });
        let mut pending = outgoing();
        pending.id = "two".into();
        let mut with_files = failed.clone();
        with_files.files.push(OutFile {
            file: file("a", 1, 0),
            sent: 0,
            cancelled: false,
        });
        let mut caption = failed.clone();
        caption.text_part = None;
        // The texts that were to go with files are kept too (#145).
        let mut captioned = with_files.clone();
        captioned.text_part = None;
        let mut no_text = with_files.clone();
        no_text.text.clear();
        let saved = Outgoing::saved_texts(&[failed.clone(), pending, with_files, caption, captioned, no_text]);
        let mut loaded: Vec<Outgoing> = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        for message in &mut loaded {
            message.recover();
        }
        assert_eq!(loaded.len(), 5);
        assert_eq!(loaded[0], failed);
        assert_eq!(loaded[1].failed.as_deref(), Some(super::super::DELIVERY_UNKNOWN));
        // Its files are not kept, and it says so; what the backend was sending with them may be a caption.
        let without_files = Outgoing {
            failed: Some(super::super::FILES_NOT_KEPT.into()),
            ..failed.clone()
        };
        assert_eq!(loaded[2], without_files);
        let caption = Outgoing {
            captioned: true,
            ..failed.clone()
        };
        assert_eq!(loaded[3], caption);
        let captioned = Outgoing {
            captioned: true,
            ..without_files
        };
        assert_eq!(loaded[4], captioned);
        assert_eq!(take_failed(&mut loaded, "two").unwrap().text_send().unwrap().id, "two");
    }

    #[test]
    fn restored_text_keeps_its_options_reply_and_retry_position() {
        let mut out = outgoing();
        out.options.important = true;
        out.options.silent = true;
        out.reply = Some(ReplyTarget {
            msg: mostik_core::mock::demo(1_794_300_000_000_000).messages.remove(0),
            quote: None,
        });
        let draft = out.clone().into_draft(out.text.clone());
        assert_eq!(draft.options, out.options);
        assert_eq!(draft.reply, out.reply);
        assert_eq!(draft.retry.map(|r| r.send), out.text_send());
        out.parts = ["first", "second", "rest", "last"].map(str::to_owned).into();
        let key = out.key();
        let send = out.text_send().unwrap();
        let mut rows = vec![out];
        for i in 0..3 {
            confirm_pending(&mut rows, &key, &send.payload(i), as_it_was);
        }
        assert_eq!(rows[0].text, "last");
        let draft = rows.remove(0).into_draft("last".into());
        assert!(draft.reply.is_none() && draft.options.follows);
        assert_eq!(
            draft.retry.map(|r| r.send),
            Some(TextSend {
                id: "one".into(),
                part: 3
            })
        );
    }

    #[test]
    fn drafts_count_and_failure_toast_use_the_destination_chat() {
        let s = mostik_core::mock::demo(1_794_300_000_000_000);
        let chat = &s.chats[0];
        let mut out = outgoing();
        out.chat = chat.id.clone();
        let notice = failure_toast(&s, &out.chat, Some("offline"));
        assert!(notice.contains(&crate::app::display_title(&s, chat)) && notice.contains("offline"));
        let mut list = drafts::Drafts::new();
        assert_eq!(drafts::listed(&s, &list, std::slice::from_ref(&out)), 0);
        out.failed = Some("offline".into());
        let draft = drafts::Draft {
            text: "draft".into(),
            ..drafts::Draft::default()
        };
        list.insert(DraftKey::Chat(out.chat.clone()), draft.clone());
        assert_eq!(drafts::listed(&s, &list, std::slice::from_ref(&out)), 2);
        out.chat = ChatId("missing".into());
        list.insert(DraftKey::Chat(out.chat.clone()), draft);
        assert_eq!(drafts::listed(&s, &list, &[out]), 1);
    }

    #[test]
    fn failed_text_never_replaces_newer_work() {
        let mut out = outgoing();
        let mut draft = drafts::Draft::default();
        assert!(out.can_restore(&draft, false));
        draft.options.silent = true;
        assert!(!out.can_restore(&draft, false));
        draft.options.silent = false;
        assert!(!out.can_restore(&draft, true));
        draft.text = out.text.clone();
        assert!(!out.can_restore(&draft, false));
        draft.text.clear();
        draft.reply = Some(ReplyTarget {
            msg: mostik_core::mock::demo(1_794_300_000_000_000).messages.remove(0),
            quote: None,
        });
        assert!(!out.can_restore(&draft, false));
        out.attempts = 2;
        assert!(!out.can_restore(&drafts::Draft::default(), false));
    }

    #[test]
    fn only_failed_sends_are_listed_and_retryable_once_with_the_remaining_parts() {
        let mut out = outgoing();
        out.files = ["sent", "left", "cancelled"]
            .map(|name| OutFile {
                file: file(name, 10, 0),
                sent: 10,
                cancelled: name == "cancelled",
            })
            .into();
        assert_eq!(out.draft_preview(), None);
        out.keep_remaining("tail".into(), &["sent".into()]);
        assert!(out.options.follows);
        assert_eq!(out.files.len(), 2);
        out.failed = Some("failed".into());
        assert_eq!(out.draft_preview().as_deref(), Some("tail · left"));
        out.text.clear();
        assert_eq!(out.draft_preview().as_deref(), Some("left"));
        let mut list = vec![out.clone()];
        assert_eq!(take_failed(&mut list, "one"), Some(out));
        assert_eq!(take_failed(&mut list, "one"), None);
        list.push(outgoing());
        assert_eq!(take_failed(&mut list, "one"), None);
    }

    /// A file attached again after it was overwritten keeps one card, which shows it as it is now.
    #[test]
    fn a_file_attached_again_takes_its_new_size() {
        let mut list = vec![file("/tmp/a.png", 10, 1), file("/tmp/b.png", 20, 1)];
        add_files(&mut list, vec![file("/tmp/a.png", 30, 2), file("/tmp/c.png", 40, 1)]);
        assert_eq!(
            list,
            [
                file("/tmp/a.png", 30, 2),
                file("/tmp/b.png", 20, 1),
                file("/tmp/c.png", 40, 1)
            ]
        );
    }

    /// Changes of one message go one at a time, each to its end; those of another do not wait (#143).
    #[test]
    fn a_change_of_a_message_waits_for_the_one_before() {
        use std::pin::pin;
        use std::task::Context;
        let key = |ts| (ChatId("turns".into()), ts);
        let cx = &mut Context::from_waker(Waker::noop());
        let Poll::Ready(first) = pin!(turn(key(1))).poll(cx) else {
            panic!("nothing to wait for")
        };
        let mut second = pin!(turn(key(1)));
        let mut third = pin!(turn(key(1)));
        assert!(second.as_mut().poll(cx).is_pending() && third.as_mut().poll(cx).is_pending());
        assert!(pin!(turn(key(2))).poll(cx).is_ready());
        drop(first);
        let Poll::Ready(turn) = second.poll(cx) else {
            panic!("its turn")
        };
        assert!(third.as_mut().poll(cx).is_pending());
        drop(turn);
        assert!(third.poll(cx).is_ready());
        assert!(CHANGING.with_borrow(HashMap::is_empty));
    }

    /// "Important" set since the editor opened keeps with the edit (#143).
    #[test]
    fn an_edit_sends_whole_what_has_more_than_text() {
        let mut m = mostik_core::mock::demo(0).messages.remove(0);
        (m.attachments, m.forwarded, m.important) = (vec![], vec![], false);
        assert!(!edited_whole(Some(&m)));
        m.important = true;
        assert!(edited_whole(Some(&m)) && edited_whole(None));
    }

    /// A forward tried again goes as the same message till it is known to have gone, so that it never comes
    /// twice; another one, or one much later, is a new message (#145).
    #[test]
    fn a_forward_again_is_the_one_that_failed() {
        let to = |chat: &str, text: &str| (ChatId("from".into()), 5, ChatId(chat.into()), text.to_owned());
        let key = to("a", "look");
        let id = |key: &ForwardKey, now, new: &str| forward_id(key, now, || new.to_owned());
        assert_eq!(id(&key, 0, "1"), "1");
        // Still on its way.
        assert_eq!(id(&key, 5, "2"), "1");
        assert_eq!(id(&to("b", "look"), 5, "3"), "3");
        assert_eq!(id(&to("a", ""), 5, "4"), "4");
        // Failed: the time goes from then on.
        forward_answered(&key, FORWARD_RETRY, false);
        assert_eq!(id(&key, 2 * FORWARD_RETRY - 1, "5"), "1");
        assert_eq!(id(&key, 3 * FORWARD_RETRY, "6"), "6");
        // Gone: the next one is of its own.
        forward_answered(&key, 3 * FORWARD_RETRY, true);
        assert_eq!(id(&key, 3 * FORWARD_RETRY, "7"), "7");
    }
}
