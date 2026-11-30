//! What was open when Mostik closed: the chat and its thread, and the sidebar sections collapsed.
//! Kept in `localStorage` and opened again at the next start, as Slack does.

use std::collections::HashSet;

use mostik_core::{ChatId, Timestamp};
use serde::{Deserialize, Serialize};

const OPEN_KEY: &str = "mostik.open";
const COLLAPSED_KEY: &str = "mostik.collapsed";

/// The chat open and the parent of its open thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Open {
    pub chat: ChatId,
    pub thread: Option<Timestamp>,
}

thread_local! {
    /// The thread open when Mostik closed is being opened again: what opens meanwhile is not
    /// saved, or a failed or slow restore would forget it for good.
    static RESTORING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn restoring() -> bool {
    RESTORING.get()
}

pub fn set_restoring(on: bool) {
    RESTORING.set(on);
}

pub fn load_open() -> Option<Open> {
    crate::storage::load(OPEN_KEY)
}

pub fn save_open(open: &Open) {
    crate::storage::save(OPEN_KEY, open);
}

/// The ids of the collapsed sidebar sections.
pub fn load_collapsed() -> HashSet<String> {
    crate::storage::load::<Vec<String>>(COLLAPSED_KEY)
        .map(|v| v.into_iter().collect())
        .unwrap_or_default()
}

pub fn save_collapsed(collapsed: &HashSet<String>) {
    crate::storage::save(COLLAPSED_KEY, &collapsed.iter().collect::<Vec<_>>());
}
