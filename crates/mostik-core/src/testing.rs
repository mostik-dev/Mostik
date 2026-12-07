//! Small builders for the tests of this crate: a chat and the messages in it. (`mock::demo` is
//! behind the `mock` feature and too big for a unit test.)

use crate::model::*;

/// A chat with no name, members or messages.
pub fn chat(id: &str, kind: ChatKind) -> Chat {
    Chat::new(ChatId(id.to_owned()), kind)
}

/// A plain text message of `chat` by `author`, at time `ts` with sequence number `seq`.
pub fn message(chat: &str, ts: Timestamp, seq: u64, author: &str, text: &str) -> Message {
    Message {
        chat_id: ChatId(chat.to_owned()),
        ts,
        author: UserId(author.to_owned()),
        text: text.to_owned(),
        thread_parent: None,
        edited: false,
        important: false,
        reactions: vec![],
        thread: None,
        seq_no: seq,
        attachments: vec![],
        forwarded: vec![],
        call: None,
        system: None,
        reads: None,
        media: None,
    }
}

/// A reply in the thread of the message at `parent`.
pub fn reply(chat: &str, ts: Timestamp, seq: u64, author: &str, text: &str, parent: Timestamp) -> Message {
    Message {
        thread_parent: Some(parent),
        ..message(chat, ts, seq, author, text)
    }
}
