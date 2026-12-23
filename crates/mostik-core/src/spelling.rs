//! The words of a message field whose spelling Mostik checks itself (#99): words of letters, with
//! a hyphen or an apostrophe between letters (`кто-то`, `don't`). What is not prose is left out:
//! a mention or tag (`@ivan`, `#news`), an emoji code (`:smile:`), and any token with digits,
//! dots, slashes or other signs inside it, such as an address, a file name, a time or `snake_case`.

use std::ops::Range;

use crate::markup::{Mentionable, mention_ranges};

/// The longest word sent for checking, in characters: a longer one is not a word.
pub const WORD_MAX: usize = 64;

/// Byte ranges of the words of `text` to check, in order.
pub fn words(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    for token in text.split(|c: char| c.is_whitespace() || c == '\u{200B}') {
        let start = at;
        at += token.len() + text[start + token.len()..].chars().next().map_or(0, char::len_utf8);
        if let Some(word) = word_of(token) {
            out.push(start + word.start..start + word.end);
        }
    }
    out
}

/// [`words`] of `text` without the names in its mentions: a name is not in a dictionary, and only
/// its first word follows the `@` (`@Name Surname`).
pub fn words_but_names(text: &str, who: &Mentionable) -> Vec<Range<usize>> {
    let mut out = words(text);
    if text.contains('@') {
        let names = mention_ranges(text, who);
        // Both go in the order of the text.
        let mut names = names.iter().peekable();
        out.retain(|w| {
            while names.next_if(|n| n.end <= w.start).is_some() {}
            names.peek().is_none_or(|n| w.end <= n.start)
        });
    }
    out
}

/// A script the dictionaries have words of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    Cyrillic,
    Latin,
}

/// The script of `word`, by its first letter; `None` for one no dictionary has.
pub fn script(word: &str) -> Option<Script> {
    match word.chars().find(|c| c.is_alphabetic())? {
        '\u{400}'..='\u{52F}' => Some(Script::Cyrillic),
        'a'..='z' | 'A'..='Z' | '\u{C0}'..='\u{24F}' | '\u{1E00}'..='\u{1EFF}' => Some(Script::Latin),
        _ => None,
    }
}

/// Whether `word` has a letter neither Russian nor English has: `ї`, `ß`.
fn foreign(word: &str) -> bool {
    word.chars()
        .any(|c| c.is_alphabetic() && !c.is_ascii() && !matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё'))
}

/// Whether the words of `script` in a text, each with whether a dictionary has it, are of a
/// language without one: at least a third are not found, and some of those have letters of another
/// language, or the system is in one of this script (`likely`). A foreign name or a slip among English or
/// Russian words is no such text.
pub fn other_language<'a>(script: Script, likely: bool, words: impl Iterator<Item = (&'a str, bool)>) -> bool {
    let (mut all, mut unknown, mut of_other) = (0usize, 0usize, false);
    for (word, right) in words.filter(|(w, _)| self::script(w) == Some(script)) {
        all += 1;
        if !right {
            unknown += 1;
            of_other |= foreign(word);
        }
    }
    unknown > 0 && (of_other || likely) && unknown * 3 >= all
}

/// Whether the system's language `locale` (`de-DE`) is one in Latin letters without a dictionary:
/// Mostik has those of Russian and English only.
pub fn other_latin(locale: &str) -> bool {
    const LANGUAGES: [&str; 36] = [
        "af", "az", "ca", "cs", "cy", "da", "de", "es", "et", "eu", "fi", "fr", "ga", "gl", "hr", "hu", "id", "is",
        "it", "lt", "lv", "ms", "mt", "nb", "nl", "nn", "no", "pl", "pt", "ro", "sk", "sl", "sq", "sv", "tr", "vi",
    ];
    let language = locale.split(['-', '_']).next().unwrap_or_default().to_lowercase();
    LANGUAGES.contains(&language.as_str())
}

/// The word of a whitespace-separated token, without the punctuation around it, if it is one.
fn word_of(token: &str) -> Option<Range<usize>> {
    let start = token.find(char::is_alphanumeric)?;
    let end = token
        .rfind(char::is_alphanumeric)
        .map(|i| i + token[i..].chars().next().map_or(0, char::len_utf8))?;
    let (lead, core) = (&token[..start], &token[start..end]);
    // A mention, a tag or an emoji code.
    if lead.ends_with(['@', '#', ':']) {
        return None;
    }
    let mut prev = None;
    for c in core.chars() {
        let joint = matches!(c, '-' | '\'' | '’');
        if !(c.is_alphabetic() || joint && prev.is_some_and(char::is_alphabetic)) {
            return None;
        }
        prev = Some(c);
    }
    (core.chars().count() <= WORD_MAX).then_some(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(text: &str) -> Vec<&str> {
        words(text).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn words_go_without_the_punctuation_around_them() {
        assert_eq!(
            list("Привет, мир! «Ёлка» (и) слово…"),
            ["Привет", "мир", "Ёлка", "и", "слово"]
        );
        assert_eq!(list("  hello\nworld\u{200B}again  "), ["hello", "world", "again"]);
        assert_eq!(list(""), Vec::<&str>::new());
    }

    #[test]
    fn a_hyphen_or_an_apostrophe_between_letters_stays_in_the_word() {
        assert_eq!(
            list("кто-то don't it’s -- - 'quoted'"),
            ["кто-то", "don't", "it’s", "quoted"]
        );
        assert_eq!(list("пол--слова"), Vec::<&str>::new());
    }

    #[test]
    fn mentions_codes_and_technical_tokens_are_not_checked() {
        let text = "@ivan #news :smile: example.com 10:30 a/b snake_case v2 3d 50% ok";
        assert_eq!(list(text), ["ok"]);
    }

    #[test]
    fn a_very_long_run_of_letters_is_not_a_word() {
        let long = "а".repeat(WORD_MAX + 1);
        assert!(list(&long).is_empty());
        assert_eq!(list(&"а".repeat(WORD_MAX)).len(), 1);
    }

    #[test]
    fn ranges_point_into_the_text() {
        let text = "ёж и «кот»";
        assert_eq!(words(text), [0..4, 5..7, 10..16]);
    }

    #[test]
    fn names_in_mentions_are_not_words_to_check() {
        let who = Mentionable {
            people: &["Иван Царьков", "Иван"],
            channels: &["backend"],
            ids: &[],
        };
        let list =
            |text: &'static str| -> Vec<&str> { words_but_names(text, &who).into_iter().map(|r| &text[r]).collect() };
        assert_eq!(list("@Иван Царьков, привет"), ["привет"]);
        assert_eq!(list("(@Иван Царьков) и Царьков"), ["и", "Царьков"]);
        // Not a mention: a name goes on, or an address.
        assert_eq!(list("@Иван Царьковский"), ["Царьковский"]);
        assert_eq!(list("Царьков без упоминания"), ["Царьков", "без", "упоминания"]);
    }

    #[test]
    fn a_text_in_another_language_is_told_by_its_letters() {
        let of = |script, words: &[(&str, bool)]| other_language(script, false, words.iter().copied());
        let ukrainian = [("Привіт", false), ("як", true), ("справи", false), ("буду", true)];
        assert!(of(Script::Cyrillic, &ukrainian));
        assert!(of(Script::Latin, &[("schön", false), ("dass", false), ("in", true)]));
        // Misspelled Russian has Russian letters; the scripts are apart.
        assert!(!of(
            Script::Cyrillic,
            &[("превет", false), ("дила", false), ("schön", false)]
        ));
        // A name in a text otherwise right.
        assert!(!of(
            Script::Latin,
            &[("Beyoncé", false), ("sang", true), ("a", true), ("song", true)]
        ));
    }

    #[test]
    fn the_system_tells_of_another_language_in_latin_letters() {
        for (locale, other) in [
            ("de-DE", true),
            ("pl", true),
            ("en-US", false),
            ("ru", false),
            ("uk", false),
            ("", false),
        ] {
            assert_eq!(other_latin(locale), other, "{locale}");
        }
        assert_eq!(script("Γειά"), None);
        assert_eq!(script("Ёлка"), Some(Script::Cyrillic));
    }
}
