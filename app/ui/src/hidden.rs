//! Chats hidden from the sidebar with "×", as closing a conversation in Slack. Kept in
//! `localStorage`: chat → time of its last message when it was hidden. A hidden chat comes back
//! with a new message (a muted one only with a counted mention) or when it is opened. The other way round,
//! a chat opened from "Find a conversation" stays in the sidebar whatever its filter, until "×".

use std::collections::{HashMap, HashSet};

use mostik_core::{Chat, ChatId, Timestamp};

pub type Hidden = HashMap<ChatId, Timestamp>;

const KEY: &str = "mostik.hidden";

/// Chats opened from "Find a conversation": the sidebar filter ("Active", hiding muted ones) does
/// not hide them, or one found there would go again as soon as another chat is opened.
pub type Kept = HashSet<ChatId>;

const KEPT_KEY: &str = "mostik.kept";

pub fn load_kept() -> Kept {
    crate::storage::load::<Vec<ChatId>>(KEPT_KEY)
        .map(|v| v.into_iter().collect())
        .unwrap_or_default()
}

pub fn save_kept(kept: &Kept) {
    crate::storage::save(KEPT_KEY, &kept.iter().collect::<Vec<_>>());
}

pub fn load() -> Hidden {
    crate::storage::load::<Vec<(ChatId, Timestamp)>>(KEY)
        .map(|v| v.into_iter().collect())
        .unwrap_or_default()
}

pub fn save(hidden: &Hidden) {
    crate::storage::save(KEY, &hidden.iter().collect::<Vec<_>>());
}

/// Whether the chat, hidden when its last message was at `at`, has something new to show again.
pub fn came_back(ch: &Chat, at: Timestamp) -> bool {
    ch.counted_mentions() > 0 || (ch.last_ts > at && !ch.muted)
}

/// Whether the sidebar hides the chat.
pub fn hides(hidden: &Hidden, ch: &Chat) -> bool {
    hidden.get(&ch.id).is_some_and(|&at| !came_back(ch, at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mostik_core::ChatKind;

    fn chat(last_ts: Timestamp, muted: bool, mentions: u32) -> Chat {
        Chat {
            name: "general".into(),
            member_count: 2,
            other_mentions: (1..=mentions.into()).collect(),
            muted,
            last_ts,
            ..Chat::new(ChatId("c".into()), ChatKind::Group { public: true })
        }
    }

    #[test]
    fn hidden_chat_comes_back_with_news() {
        let hidden = Hidden::from([(ChatId("c".into()), 10)]);
        assert!(hides(&hidden, &chat(10, false, 0)));
        assert!(!hides(&hidden, &chat(11, false, 0)));
        // A muted chat waits for a mention.
        assert!(hides(&hidden, &chat(11, true, 0)));
        assert!(!hides(&hidden, &chat(11, true, 1)));
        assert!(hides(
            &hidden,
            &Chat {
                mute_mentions: true,
                ..chat(11, true, 1)
            }
        ));
        assert!(!hides(&Hidden::new(), &chat(10, false, 0)));
    }
}
