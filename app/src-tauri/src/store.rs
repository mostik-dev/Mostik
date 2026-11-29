//! Session cookies are kept in the system password store via `keyring`: the Secret Service
//! (KWallet / GNOME Keyring) on Linux, the Credential Manager on Windows, the login keychain on macOS.
//!
//! The Credential Manager holds at most 1280 UTF-16 characters per credential, less than a typical
//! cookie jar, so there the secret is split into parts: `yandex-session`, `yandex-session.1`, …
//! On Linux and macOS it always fits into the first one.

use mostik_yandex::session::CookieJar;

const SERVICE: &str = "dev.mostik.client";
const ACCOUNT: &str = "yandex-session";

/// Lets a debug build keep its session under another service name, so that a test copy signs
/// in with its own account and never reads, rewrites or signs out the session of the copy the
/// user runs. Release builds ignore it.
const SERVICE_ENV: &str = "MOSTIK_KEYRING_SERVICE";

/// Longest part in UTF-16 code units: the Credential Manager keeps a password as UTF-16
/// in a blob of at most 2560 bytes.
#[cfg(windows)]
const PART_LEN: usize = 1280;
#[cfg(not(windows))]
const PART_LEN: usize = usize::MAX;

/// The service name the session is kept under: [`SERVICE`], or [`SERVICE_ENV`] in a debug build.
fn service() -> String {
    std::env::var(SERVICE_ENV)
        .ok()
        .filter(|s| cfg!(debug_assertions) && !s.is_empty())
        .unwrap_or_else(|| SERVICE.to_owned())
}

/// Saved session, if there is one and it still has the session cookie.
pub fn load() -> Option<CookieJar> {
    load_from(&service())
}

/// Saves the session in the password store.
pub fn save(jar: &CookieJar) -> Result<(), String> {
    save_to(&service(), jar)
}

/// Forgets the saved session. An error means it is still there: a locked or unreachable
/// password store would hand it to the next start.
pub fn delete() -> Result<(), String> {
    delete_parts(&service(), 0)
}

/// The key the plugins' registry at `place` (a hash of its directory's path) is signed with
/// (hex), kept in the password store beside the session: whoever can write the app's data
/// directory cannot, without it, approve a plugin by editing the registry. Made on first use.
/// `None` when the password store cannot be had. Each place has its own, so two data directories
/// (a test copy beside the user's Mostik) do not sign each other's registries.
/// Waits at most `wait` (the password store may wait for the user to unlock it).
pub fn plugins_key(place: &str, wait: std::time::Duration) -> Option<String> {
    let place = place.to_owned();
    in_order(move || read_plugins_key(&place), Some(wait))?
}

fn read_plugins_key(place: &str) -> Option<String> {
    let entry = keyring::Entry::new(&service(), &format!("plugins-key-{place}")).ok()?;
    match entry.get_password() {
        Ok(key) if key.len() == 64 => Some(key),
        Ok(_) | Err(keyring::Error::NoEntry) => {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes).ok()?;
            let key: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            entry.set_password(&key).ok()?;
            Some(key)
        }
        Err(e) => {
            eprintln!("password store: the plugins' key: {e}");
            None
        }
    }
}

/// Which signature of the plugins' registry at `place` Mostik wrote last: the one it committed,
/// and one it is writing now (set before the file is written, so a crash between leaves either
/// file one it knows). `None` when the password store cannot be had.
/// Waits at most `wait`.
pub fn plugins_marks(place: &str, wait: std::time::Duration) -> Option<PluginsMarks> {
    let place = place.to_owned();
    in_order(move || read_plugins_marks(&place), Some(wait))?
}

fn read_plugins_marks(place: &str) -> Option<PluginsMarks> {
    Some(PluginsMarks {
        committed: read_entry(&format!("{COMMITTED}-{place}"))?,
        pending: read_entry(&format!("{PENDING}-{place}"))?,
    })
}

/// The value of entry `name`: `Some(None)` when there is none, `None` when the store cannot be had.
fn read_entry(name: &str) -> Option<Option<String>> {
    let entry = keyring::Entry::new(&service(), name).ok()?;
    match entry.get_password() {
        Ok(value) => Some(Some(value)),
        Err(keyring::Error::NoEntry) => Some(None),
        Err(e) => {
            eprintln!("password store: {name}: {e}");
            None
        }
    }
}

/// Sets (`Some`) or removes entry `name`.
fn write_entry(name: &str, value: Option<&str>) -> Result<(), String> {
    let entry = keyring::Entry::new(&service(), name).map_err(|e| e.to_string())?;
    match value {
        Some(value) => entry.set_password(value).map_err(|e| e.to_string()),
        None => match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        },
    }
}

/// Whose the plugins' data at `place` are (a hash of the account's ID), kept in the password store:
/// what can write the data directory cannot pass them off as another account's. `Some(None)` when
/// none is noted, `None` when the store cannot be had (or did not answer within `wait`).
pub fn plugins_owner(place: &str, wait: std::time::Duration) -> Option<Option<String>> {
    let name = format!("{OWNER}-{place}");
    in_order(move || read_entry(&name), Some(wait))?
}

/// Notes (`Some`) or forgets whose the plugins' data at `place` are (see [`plugins_owner`]).
pub fn set_plugins_owner(place: &str, owner: Option<&str>) -> Result<(), String> {
    let (name, owner) = (format!("{OWNER}-{place}"), owner.map(str::to_owned));
    in_order(move || write_entry(&name, owner.as_deref()), Some(MARK_WAIT))
        .unwrap_or_else(|| Err("the system's password store did not answer".into()))
}

/// See [`plugins_marks`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginsMarks {
    pub committed: Option<String>,
    pub pending: Option<String>,
}

/// Notes `mark` as the signature of the plugins' registry at `place` being written (`pending`) or
/// written (not `pending`); `None` forgets the pending one. Waits at most [`MARK_WAIT`]: the
/// plugins' state is locked meanwhile, and a password store may wait for the user (to unlock it,
/// or to let this build of Mostik in). A write not waited for still happens, before any asked
/// after it.
pub fn set_plugins_mark(place: &str, pending: bool, mark: Option<&str>) -> Result<(), String> {
    let (place, mark) = (place.to_owned(), mark.map(str::to_owned));
    in_order(
        move || write_plugins_mark(&place, pending, mark.as_deref()),
        Some(MARK_WAIT),
    )
    .unwrap_or_else(|| Err("the system's password store did not answer".into()))
}

/// Forgets `mark` as the pending signature of the registry at `place` once the writes asked before
/// are done, if it still is the pending one: for a write of the registry given up on (the password
/// store did not answer in time, or the file was not written). Not waited for.
pub fn forget_pending_mark(place: &str, mark: &str) {
    let (place, mark) = (place.to_owned(), mark.to_owned());
    let _ = in_order(
        move || {
            if read_plugins_marks(&place).is_some_and(|m| m.pending.as_deref() == Some(mark.as_str())) {
                let _ = write_plugins_mark(&place, true, None);
            }
        },
        Some(std::time::Duration::ZERO),
    );
}

/// How long a write of [`set_plugins_mark`] is waited for, and a read outside the first load.
pub const MARK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// How long the first load of the plugins waits for the password store: long enough to unlock it.
pub const LOAD_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Runs `job` on the one thread that reads and writes the plugins' entries of the password store,
/// after every job asked before it: so the marks never go back, whatever a caller stopped waiting
/// for. `None` when the thread is not there, or after `wait`.
fn in_order<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
    wait: Option<std::time::Duration>,
) -> Option<T> {
    use std::sync::{OnceLock, mpsc};
    type Job = Box<dyn FnOnce() + Send>;
    static QUEUE: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        // If the thread cannot start, the queue's end goes with it and every job is refused.
        let _ = std::thread::Builder::new()
            .name("password-store".into())
            .spawn(move || rx.into_iter().for_each(|job| job()));
        tx
    });
    let (tx, rx) = mpsc::sync_channel(1);
    queue
        .send(Box::new(move || {
            let _ = tx.send(job());
        }))
        .ok()?;
    match wait {
        Some(wait) => rx.recv_timeout(wait).ok(),
        None => rx.recv().ok(),
    }
}

fn write_plugins_mark(place: &str, pending: bool, mark: Option<&str>) -> Result<(), String> {
    let name = if pending { PENDING } else { COMMITTED };
    write_entry(&format!("{name}-{place}"), mark)
}

const COMMITTED: &str = "plugins-registry";
const PENDING: &str = "plugins-registry-pending";
const OWNER: &str = "plugins-owner";

fn entry(service: &str, part: usize) -> keyring::Result<keyring::Entry> {
    if part == 0 {
        keyring::Entry::new(service, ACCOUNT)
    } else {
        keyring::Entry::new(service, &format!("{ACCOUNT}.{part}"))
    }
}

fn load_from(service: &str) -> Option<CookieJar> {
    let mut secret = String::new();
    for part in 0.. {
        match entry(service, part).and_then(|e| e.get_password()) {
            Ok(s) => secret.push_str(&s),
            Err(_) if part > 0 => break,
            Err(_) => return None,
        }
    }
    serde_json::from_str::<CookieJar>(&secret)
        .ok()
        .filter(CookieJar::has_session)
}

fn save_to(service: &str, jar: &CookieJar) -> Result<(), String> {
    let secret = serde_json::to_string(jar).map_err(|e| e.to_string())?;
    let parts = split(&secret, PART_LEN);
    for (i, part) in parts.iter().enumerate() {
        entry(service, i)
            .and_then(|e| e.set_password(part))
            .map_err(|e| format!("could not save the session to the password store: {e}"))?;
    }
    // Parts left over from a longer session would corrupt the next load.
    delete_parts(service, parts.len())
}

/// Deletes the parts from `first` on, up to the first missing one.
fn delete_parts(service: &str, first: usize) -> Result<(), String> {
    for part in first.. {
        match entry(service, part).and_then(|e| e.delete_credential()) {
            Ok(()) => {}
            Err(keyring::Error::NoEntry) => break,
            Err(e) => return Err(format!("could not delete the session from the password store: {e}")),
        }
    }
    Ok(())
}

/// Splits `s` into pieces of at most `max` UTF-16 code units, never inside a character.
fn split(s: &str, max: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut units) = (0, 0);
    for (i, c) in s.char_indices() {
        if units > 0 && units + c.len_utf16() > max {
            parts.push(&s[start..i]);
            (start, units) = (i, 0);
        }
        units += c.len_utf16();
    }
    parts.push(&s[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_keeps_parts_within_the_limit() {
        // `€` is one UTF-16 unit in three bytes, `𝄞` is two units in four bytes.
        let s = "ab€𝄞cd".repeat(100);
        for max in [2, 3, 5, 1280] {
            let parts = split(&s, max);
            assert_eq!(parts.concat(), s);
            assert!(parts.iter().all(|p| !p.is_empty() && p.encode_utf16().count() <= max));
        }
    }

    #[test]
    fn jobs_run_in_the_order_asked_even_when_not_waited_for() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let slow = Arc::clone(&seen);
        // Given up on: it still runs, and before the next one.
        let first = in_order(
            move || {
                std::thread::sleep(Duration::from_millis(200));
                slow.lock().unwrap().push(1);
            },
            Some(Duration::from_millis(10)),
        );
        assert!(first.is_none());
        let fast = Arc::clone(&seen);
        let second = in_order(move || fast.lock().unwrap().push(2), None);
        assert_eq!(second, Some(()));
        assert_eq!(*seen.lock().unwrap(), vec![1, 2]);
        assert_eq!(in_order(|| 7, Some(Duration::from_secs(5))), Some(7));
    }

    #[test]
    fn short_secret_is_one_part() {
        assert_eq!(split("{}", PART_LEN), vec!["{}"]);
    }

    /// Round trip through the real Credential Manager with a jar several credentials long.
    #[cfg(windows)]
    #[test]
    fn long_session_round_trips_through_credential_manager() {
        use mostik_yandex::session::{SESSION_COOKIE, StoredCookie};

        let jar = |count: usize| CookieJar {
            cookies: (0..count)
                .map(|i| StoredCookie {
                    name: if i == 0 {
                        SESSION_COOKIE.into()
                    } else {
                        format!("cookie{i}")
                    },
                    value: "v".repeat(200),
                    domain: ".yandex.ru".into(),
                })
                .collect(),
        };
        let service = format!("{SERVICE}.test.{}", std::process::id());

        let long = jar(30);
        save_to(&service, &long).unwrap();
        assert_eq!(load_from(&service), Some(long));

        // A shorter session must not pick up the leftover parts of the longer one.
        let short = jar(2);
        save_to(&service, &short).unwrap();
        assert_eq!(load_from(&service), Some(short));

        delete_parts(&service, 0).unwrap();
        assert_eq!(load_from(&service), None);
    }
}
