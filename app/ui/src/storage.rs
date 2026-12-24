//! `localStorage`, where the UI keeps its preferences and what it remembers on this device. A
//! browser may give none (a private window) or refuse a write: then nothing is kept and the
//! defaults apply.

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Every key of Mostik's starts with it.
const PREFIX: &str = "mostik.";

/// What went wrong while signing out, or why the session ended, as the backend said it, for the login screen
/// of the page loaded again: while the saved
/// session may still be there, also of the next starts, so that it does not open by itself.
pub const SIGN_OUT_NOTE: &str = "mostik.sign_out_note";

/// Keys that outlive a sign-out: preferences of this computer rather than of the account, and what
/// became of the sign-out. The rest of Mostik's keys (drafts, hidden chats, the chat order, the
/// chosen organization, recent emoji…) belong to the account and go with it.
const DEVICE_KEYS: [&str; 4] = ["mostik.settings", "mostik.sidebar_w", "mostik.thread_w", SIGN_OUT_NOTE];

thread_local! {
    /// The account's keys are out of reach until the page loads again ([`withhold_account`]).
    static WITHHELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn of_account(key: &str) -> bool {
    key.starts_with(PREFIX) && !DEVICE_KEYS.contains(&key)
}

fn withheld(key: &str) -> bool {
    WITHHELD.get() && of_account(key)
}

/// The account's keys stay as they are, neither read nor written, until the page loads again: whose
/// session this is is not known, or the page is about to load again for another account.
pub fn withhold_account() {
    WITHHELD.set(true);
}

/// Removes the account's keys, all of Mostik's but the device's, even withheld ones.
pub fn forget_account() {
    for key in local::keys().iter().filter(|k| of_account(k)) {
        local::remove(key);
    }
}

/// What is kept under the account's keys, by key; nothing while they are withheld.
#[cfg(test)]
pub fn account_data() -> Vec<(String, String)> {
    if WITHHELD.get() {
        return vec![];
    }
    local::keys()
        .into_iter()
        .filter(|k| of_account(k))
        .filter_map(|k| local::get(&k).map(|value| (k, value)))
        .collect()
}

/// The page's `localStorage`, if there is one.
#[cfg(target_arch = "wasm32")]
mod local {
    fn storage() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok().flatten()
    }

    pub fn get(key: &str) -> Option<String> {
        storage()?.get_item(key).ok().flatten()
    }

    pub fn set(key: &str, value: &str) {
        if let Some(s) = storage() {
            let _ = s.set_item(key, value);
        }
    }

    pub fn remove(key: &str) {
        if let Some(s) = storage() {
            let _ = s.remove_item(key);
        }
    }

    pub fn keys() -> Vec<String> {
        let Some(s) = storage() else { return vec![] };
        (0..s.length().unwrap_or(0))
            .filter_map(|i| s.key(i).ok().flatten())
            .collect()
    }
}

/// Without a page (the native tests) the keys are kept in memory, apart for each thread.
#[cfg(not(target_arch = "wasm32"))]
mod local {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    thread_local! {
        static KEPT: RefCell<BTreeMap<String, String>> = const { RefCell::new(BTreeMap::new()) };
    }

    pub fn get(key: &str) -> Option<String> {
        KEPT.with_borrow(|k| k.get(key).cloned())
    }

    pub fn set(key: &str, value: &str) {
        KEPT.with_borrow_mut(|k| k.insert(key.into(), value.into()));
    }

    pub fn remove(key: &str) {
        KEPT.with_borrow_mut(|k| k.remove(key));
    }

    pub fn keys() -> Vec<String> {
        KEPT.with_borrow(|k| k.keys().cloned().collect())
    }
}

/// The page loads again: what was withheld is within reach.
#[cfg(test)]
pub fn page_loads_again() {
    WITHHELD.set(false);
}

/// The text kept under `key`.
pub fn get(key: &str) -> Option<String> {
    if withheld(key) {
        return None;
    }
    local::get(key)
}

/// Keeps `value` under `key`.
pub fn set(key: &str, value: &str) {
    if !withheld(key) {
        local::set(key, value);
    }
}

/// Forgets `key`.
pub fn remove(key: &str) {
    if !withheld(key) {
        local::remove(key);
    }
}

/// The value kept under `key` as JSON; `None` when there is none or it does not parse.
pub fn load<T: DeserializeOwned>(key: &str) -> Option<T> {
    serde_json::from_str(&get(key)?).ok()
}

/// Keeps `value` under `key` as JSON.
pub fn save<T: Serialize + ?Sized>(key: &str, value: &T) {
    if let Ok(v) = serde_json::to_string(value) {
        set(key, &v);
    }
}
