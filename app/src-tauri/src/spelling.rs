//! Spelling (#50, #99). Mostik checks the words of a message field itself, on every system, with
//! the `ru_RU` and `en_US` hunspell dictionaries it carries (see `dictionaries/README.md`) and the
//! user's own words: WebView2 on Windows checks in one language only, the one of the Windows
//! interface, and the browsers of each system differ. The UI asks for the words it shows
//! (`backend::speller`) and underlines the misspelled ones itself.
//!
//! The dictionaries, their licenses and the note on where they come from are written to the app
//! data folder at start, so every copy of Mostik has their notices. On Linux that folder also goes
//! in front of `XDG_DATA_DIRS`, for WebKitGTK's own checking through enchant, which the UI falls
//! back on where WebKit cannot underline a word itself (no CSS Custom Highlight API): enchant looks
//! for dictionaries in `<dir>/hunspell` of each of those, the system's included, and many systems
//! have none for Russian or English. The user's own enchant folder (`~/.config/enchant`) stays in
//! use: `ENCHANT_CONFIG_DIR` would replace it.

use std::collections::HashSet;
#[cfg(target_os = "linux")]
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mostik_core::spelling::WORD_MAX;

const EN_AFF: &str = include_str!("../dictionaries/en_US.aff");
const EN_DIC: &str = include_str!("../dictionaries/en_US.dic");
const RU_AFF: &str = include_str!("../dictionaries/ru_RU.aff");
const RU_DIC: &str = include_str!("../dictionaries/ru_RU.dic");

/// The dictionaries with their licenses and the note on where they come from, by their path in the
/// spelling folder: the licenses ask for their notices to go with every copy.
const FILES: [(&str, &[u8]); 7] = [
    ("hunspell/en_US.aff", EN_AFF.as_bytes()),
    ("hunspell/en_US.dic", EN_DIC.as_bytes()),
    (
        "hunspell/LICENSE-en_US",
        include_bytes!("../dictionaries/LICENSE-en_US"),
    ),
    ("hunspell/ru_RU.aff", RU_AFF.as_bytes()),
    ("hunspell/ru_RU.dic", RU_DIC.as_bytes()),
    (
        "hunspell/LICENSE-ru_RU",
        include_bytes!("../dictionaries/LICENSE-ru_RU"),
    ),
    (
        "hunspell/README-dictionaries.md",
        include_bytes!("../dictionaries/README.md"),
    ),
];

/// The user's own words, one a line, in the spelling folder.
const OWN_WORDS: &str = "own-words.txt";

/// How many own words Mostik keeps: more is not a dictionary of a person.
const OWN_MAX: usize = 10_000;

/// Mostik's spell checker: its dictionaries and the user's own words. A word is right if any
/// dictionary or the user's list has it.
pub struct Speller {
    dictionaries: Vec<spellbook::Dictionary>,
    own: Mutex<HashSet<String>>,
    /// Where the own words are kept; `None` without an app data folder.
    own_file: Option<PathBuf>,
    /// The list there could not be read: no word is added, so as not to write over it.
    own_unread: bool,
}

impl Speller {
    /// The checker with the dictionaries Mostik carries, `extra` ones (aff and dic texts) and the
    /// own words kept in `dir`, the spelling folder, where the dictionaries and their notices are
    /// written too.
    pub fn load(dir: Option<&Path>, extra: &[(String, String)]) -> Self {
        if let Some(dir) = dir
            && let Err(e) = write_files(dir)
        {
            eprintln!("spelling dictionaries not written to {}: {e}", dir.display());
        }
        let builtin = [(RU_AFF, RU_DIC), (EN_AFF, EN_DIC)];
        let dictionaries = builtin
            .into_iter()
            .chain(extra.iter().map(|(aff, dic)| (aff.as_str(), dic.as_str())))
            .filter_map(|(aff, dic)| {
                spellbook::Dictionary::new(aff, dic)
                    .inspect_err(|e| eprintln!("spelling dictionary not loaded: {e}"))
                    .ok()
            })
            .collect();
        // A list that could not be read is not taken for an empty one: adding a word would write
        // over it.
        let own_file = dir.map(|d| d.join(OWN_WORDS));
        let mut own_unread = false;
        let own = match own_file.as_deref().map(std::fs::read_to_string) {
            Some(Ok(text)) => text
                .lines()
                .map(str::trim)
                .filter(|w| !w.is_empty())
                .map(str::to_owned)
                .collect(),
            Some(Err(e)) if e.kind() != io::ErrorKind::NotFound => {
                eprintln!("own spelling words not read: {e}");
                own_unread = true;
                HashSet::new()
            }
            _ => HashSet::new(),
        };
        Self {
            dictionaries,
            own: Mutex::new(own),
            own_file,
            own_unread,
        }
    }

    /// Whether `word` is spelled right. A word too long to be one is not looked at.
    pub fn check(&self, word: &str) -> bool {
        if word.chars().count() > WORD_MAX {
            return true;
        }
        let own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        own.contains(word) || own.contains(&word.to_lowercase()) || self.dictionaries.iter().any(|d| d.check(word))
    }

    /// Corrections for `word` from every dictionary, each once (case aside): the fewest edits
    /// away first and, among as many, those with its first letter, then those as long as it: a
    /// first letter is seldom the mistake. Hunspell's own order puts
    /// `ревет` before `привет` for `превет`.
    pub fn suggest(&self, word: &str, max: usize) -> Vec<String> {
        if word.chars().count() > WORD_MAX {
            return Vec::new();
        }
        let mut out: Vec<String> = Vec::new();
        for d in &self.dictionaries {
            let mut found = Vec::new();
            d.suggest(word, &mut found);
            for s in found {
                if !out.iter().any(|o| o.to_lowercase() == s.to_lowercase()) {
                    out.push(s);
                }
            }
        }
        let lower = word.to_lowercase();
        let (len, first) = (word.chars().count(), lower.chars().next());
        out.sort_by_cached_key(|s| {
            let s = s.to_lowercase();
            (edits(&lower, &s), s.chars().next() != first, s.chars().count() != len)
        });
        out.truncate(max);
        out
    }

    /// Adds `word` to the user's own words, kept on disk for the next start.
    pub fn learn(&self, word: &str) -> Result<(), String> {
        let ranges = mostik_core::spelling::words(word);
        if ranges.len() != 1 || ranges[0] != (0..word.len()) {
            return Err("not a word".into());
        }
        if self.own_unread {
            return Err("own spelling words could not be read".into());
        }
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        if own.contains(word) {
            return Ok(());
        }
        if own.len() >= OWN_MAX {
            return Err("too many own words".into());
        }
        // Kept on disk first: a word that could not be kept is not taken as added.
        let Some(file) = &self.own_file else {
            return Err("no app data folder for own spelling words".into());
        };
        let mut words: Vec<&str> = own.iter().map(String::as_str).chain([word]).collect();
        words.sort_unstable();
        write_atomically(file, format!("{}\n", words.join("\n")).as_bytes()).map_err(|e| e.to_string())?;
        own.insert(word.to_owned());
        Ok(())
    }
}

/// What turning `a` into `b` costs, in half edits: a letter put in, taken out or replaced, or two
/// neighbours swapped, is 2 (optimal string alignment distance); the common slips cost 1: a vowel
/// for another (`превет`, `сделоли`) and a doubled letter put in or taken out (`helo`).
fn edits(a: &str, b: &str) -> usize {
    const VOWELS: &str = "аеёиоуыэюяaeiouy";
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    // Whether letter `i` of `w` doubles a neighbour.
    let doubled = |w: &[char], i: usize| (i > 0 && w[i - 1] == w[i]) || w.get(i + 1) == Some(&w[i]);
    let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
    for i in 1..=a.len() {
        rows[i][0] = rows[i - 1][0] + if doubled(&a, i - 1) { 1 } else { 2 };
    }
    for j in 1..=b.len() {
        rows[0][j] = rows[0][j - 1] + if doubled(&b, j - 1) { 1 } else { 2 };
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let (x, y) = (a[i - 1], b[j - 1]);
            let replace = match () {
                _ if x == y => 0,
                _ if VOWELS.contains(x) && VOWELS.contains(y) => 1,
                _ => 2,
            };
            let take_out = if doubled(&a, i - 1) { 1 } else { 2 };
            let put_in = if doubled(&b, j - 1) { 1 } else { 2 };
            let mut d = (rows[i - 1][j] + take_out)
                .min(rows[i][j - 1] + put_in)
                .min(rows[i - 1][j - 1] + replace);
            if i > 1 && j > 1 && x == b[j - 2] && a[i - 2] == y {
                d = d.min(rows[i - 2][j - 2] + 2);
            }
            rows[i][j] = d;
        }
    }
    rows[a.len()][b.len()]
}

#[cfg(target_os = "linux")]
/// `identifier` in tauri.conf.json: the app's data and cache folders are named after it. Tauri does
/// not run yet when the dictionaries are written, nor when `appimage` chooses GStreamer's registry.
pub(crate) const IDENTIFIER: &str = "dev.mostik.client";

#[cfg(target_os = "linux")]
const ENV: &str = "XDG_DATA_DIRS";

#[cfg(target_os = "linux")]
/// The dictionaries' folder in the app data folder, where Tauri keeps it: `$XDG_DATA_HOME` or
/// `~/.local/share`.
fn spelling_dir() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))?;
    Some(data.join(IDENTIFIER).join("spelling"))
}

#[cfg(target_os = "linux")]
/// Writes the dictionaries and shows them to enchant. To be called first in `main`, while the
/// process has one thread: it sets an environment variable, before GLib reads it once for good.
pub fn install() {
    quiet_missing_providers();
    let Some(dir) = spelling_dir() else {
        return;
    };
    if let Err(e) = write_files(&dir) {
        eprintln!("spelling dictionaries not written to {}: {e}", dir.display());
        return;
    }
    let dirs = data_dirs(&dir, std::env::var_os(ENV).as_deref());
    // SAFETY: `main` calls this before it starts Tauri, so no other thread reads the environment.
    unsafe { std::env::set_var(ENV, dirs) };
}

#[cfg(target_os = "linux")]
/// Enchant loads every provider in its folder, and a distribution may ship one whose library is
/// not installed (Arch: aspell, hspell, nuspell, voikko). Each then warns on every start, though
/// hunspell checks spelling as before: those warnings are dropped, any other goes out as it was.
fn quiet_missing_providers() {
    use gtk::glib;
    glib::log_set_handler(
        Some("libenchant"),
        glib::LogLevels::LEVEL_WARNING,
        false,
        false,
        |domain, level, message| {
            if !message.contains("Error loading plugin") {
                glib::log_default_handler(domain, level, Some(message));
            }
        },
    );
}

#[cfg(target_os = "linux")]
/// `XDG_DATA_DIRS` with `ours` in front; unset or empty, it means `/usr/local/share:/usr/share`.
/// Already there (an AppImage restarted after an update inherits it), it stays as it is.
fn data_dirs(ours: &Path, current: Option<&OsStr>) -> OsString {
    let current = current
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| OsStr::new("/usr/local/share:/usr/share"));
    if std::env::split_paths(current).any(|dir| dir == ours) {
        return current.to_owned();
    }
    let mut dirs = ours.as_os_str().to_owned();
    dirs.push(":");
    dirs.push(current);
    dirs
}

/// Hunspell dictionaries of the system's other languages (see `webview::spelling_languages`)
/// where Linux keeps them, as aff and dic texts. Only UTF-8 ones: spellbook reads no other.
#[cfg(target_os = "linux")]
pub fn system_dictionaries(languages: &[String]) -> Vec<(String, String)> {
    const DIRS: [&str; 3] = ["/usr/share/hunspell", "/usr/share/myspell", "/usr/share/myspell/dicts"];
    languages
        .iter()
        .filter(|l| !matches!(l.as_str(), "ru_RU" | "en_US"))
        .filter_map(|lang| {
            DIRS.iter().find_map(|dir| {
                let aff = std::fs::read_to_string(format!("{dir}/{lang}.aff")).ok()?;
                let dic = std::fs::read_to_string(format!("{dir}/{lang}.dic")).ok()?;
                Some((aff, dic))
            })
        })
        .collect()
}

/// Writes each file that is missing or differs from the one Mostik carries.
fn write_files(dir: &Path) -> io::Result<()> {
    for (name, bytes) in FILES {
        let path = dir.join(name);
        let same = std::fs::metadata(&path).is_ok_and(|m| m.len() == bytes.len() as u64)
            && std::fs::read(&path).is_ok_and(|have| have == bytes);
        if !same {
            write_atomically(&path, bytes)?;
        }
    }
    Ok(())
}

/// Writes `path` through a temporary file of this process's own, so neither a copy cut short nor
/// two Mostiks writing at once leave a broken file.
fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = path.file_name().unwrap_or_default().to_string_lossy();
    let part = path.with_file_name(format!("{file}.{}.part", std::process::id()));
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_data_folder_is_tauris() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(conf["identifier"], IDENTIFIER);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_dictionaries_go_in_front_of_the_data_dirs() {
        let ours = Path::new("/home/u/.local/share/dev.mostik.client/spelling");
        let dirs = |current: Option<&str>| data_dirs(ours, current.map(OsStr::new)).into_string().unwrap();
        let mine = "/home/u/.local/share/dev.mostik.client/spelling";
        assert_eq!(dirs(None), format!("{mine}:/usr/local/share:/usr/share"));
        assert_eq!(dirs(Some("")), format!("{mine}:/usr/local/share:/usr/share"));
        assert_eq!(
            dirs(Some("/opt/share:/usr/share")),
            format!("{mine}:/opt/share:/usr/share")
        );
        let already = format!("/tmp/.mount_x/usr/share:{mine}:/usr/share");
        assert_eq!(dirs(Some(&already)), already);
    }

    #[test]
    fn dictionaries_are_written_once_and_put_right() {
        let dir = std::env::temp_dir().join(format!("mostik-spelling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_files(&dir).unwrap();
        let aff = dir.join("hunspell/ru_RU.aff");
        assert_eq!(std::fs::read(&aff).unwrap(), FILES[3].1);
        assert!(
            std::fs::read_to_string(dir.join("hunspell/en_US.aff"))
                .unwrap()
                .starts_with("SET UTF-8")
        );
        // A damaged copy is written again; an intact one stays as it is.
        std::fs::write(&aff, b"broken").unwrap();
        let dic = dir.join("hunspell/en_US.dic");
        let before = std::fs::metadata(&dic).unwrap().modified().unwrap();
        write_files(&dir).unwrap();
        assert_eq!(std::fs::read(&aff).unwrap(), FILES[3].1);
        assert_eq!(std::fs::metadata(&dic).unwrap().modified().unwrap(), before);
        let leftovers = std::fs::read_dir(dir.join("hunspell"))
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".part"))
            .count();
        assert_eq!(leftovers, 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn russian_and_english_are_checked_together() {
        let speller = Speller::load(None, &[]);
        // Nowhere to keep a word: it is not taken as added.
        assert!(speller.learn("фывап").is_err() && !speller.check("фывап"));
        for right in ["привет", "Москва", "кто-то", "ёлка", "ПРИВЕТ", "hello", "don't", "API"]
        {
            assert!(speller.check(right), "{right}");
        }
        for wrong in ["превет", "москва", "helo"] {
            assert!(!speller.check(wrong), "{wrong}");
        }
        assert!(speller.check(&"ъ".repeat(WORD_MAX + 1)));
        assert_eq!(speller.suggest("Превет", 6).first().map(String::as_str), Some("Привет"));
        assert_eq!(speller.suggest("tset", 6).first().map(String::as_str), Some("test"));
        assert!(speller.suggest("сделоли", 6).contains(&"сделали".to_owned()));
        assert_eq!(speller.suggest("helo", 6)[..2], ["halo", "hello"]);
        assert!(speller.suggest("helo", 2).len() <= 2);
    }

    #[test]
    fn common_slips_cost_half_an_edit() {
        assert_eq!(edits("кот", "кот"), 0);
        assert_eq!(edits("кот", "кит"), 1);
        assert_eq!(edits("кот", "кол"), 2);
        assert_eq!(edits("helo", "hello"), 1);
        assert_eq!(edits("helo", "helot"), 2);
        assert_eq!(edits("tset", "test"), 2);
        assert_eq!(edits("", "abc"), 6);
    }

    #[test]
    fn own_words_are_right_and_kept_for_the_next_start() {
        let dir = std::env::temp_dir().join(format!("mostik-own-words-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let speller = Speller::load(Some(&dir), &[]);
        assert!(!speller.check("фывап-ролдж"));
        speller.learn("фывап-ролдж").unwrap();
        speller.learn("телемостить").unwrap();
        assert!(speller.check("фывап-ролдж"));
        assert!(speller.learn("два слова").is_err());
        assert!(speller.learn("@ivan").is_err());
        let again = Speller::load(Some(&dir), &[]);
        assert!(again.check("телемостить") && again.check("Телемостить"));
        assert!(!again.check("Телемостил"));
        assert!(dir.join("hunspell/LICENSE-ru_RU").exists());
        // A list that cannot be read stays as it was.
        std::fs::write(dir.join(OWN_WORDS), b"\xff\xfe broken").unwrap();
        let broken = Speller::load(Some(&dir), &[]);
        assert!(broken.learn("абырвалг").is_err());
        assert_eq!(std::fs::read(dir.join(OWN_WORDS)).unwrap(), b"\xff\xfe broken");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
