//! Small builders for the tests of this crate. (`mock::demo` is behind the `mock` feature and too
//! big for a unit test.)

use crate::model::*;

/// A chat with no name, members or messages.
pub fn chat(id: &str, kind: ChatKind) -> Chat {
    Chat::new(ChatId(id.to_owned()), kind)
}

/// A snapshot of user `me` with `chats` and no sections, people or messages.
pub fn snapshot(me: &str, chats: Vec<Chat>) -> Snapshot {
    Snapshot {
        me: UserId(me.to_owned()),
        organization: String::new(),
        organization_avatar: None,
        organizations: vec![],
        users: vec![],
        chats,
        sections: vec![],
        messages: vec![],
        deleted: vec![],
        folders: vec![],
        thread_mutings: Default::default(),
        stickers: Default::default(),
        paused: None,
    }
}

/// A sidebar section `id` listing `chats`.
pub fn section(id: &str, chats: &[&str]) -> Section {
    Section {
        id: id.to_owned(),
        title: id.to_owned(),
        chats: chats.iter().map(|id| ChatId((*id).to_owned())).collect(),
    }
}

/// Feed message `ts` of chat `chat` by `author`, numbered `seq_no`, with `text`.
pub fn message(chat: &str, ts: Timestamp, seq_no: u64, author: &str, text: &str) -> Message {
    Message {
        chat_id: ChatId(chat.to_owned()),
        ts,
        author: UserId(author.to_owned()),
        text: text.to_owned(),
        personal_mention: false,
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
        reads: None,
        media: None,
    }
}
