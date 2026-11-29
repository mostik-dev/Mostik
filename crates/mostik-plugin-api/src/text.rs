//! What a text from a plugin may have: everything it says has to be seen.
//!
//! A plugin's text reaches the user (names and descriptions in the consent window, notices, drafts
//! the user inserts and sends, links) and, through a sent draft, other people. A character that
//! shows nothing could carry what the plugin read without anyone seeing it, and one that moves or
//! breaks lines could make the text read as something else. So texts are checked against a list
//! of such characters, wider than the controls: everything Unicode calls default-ignorable or a
//! format character, line and paragraph separators, variation selectors, fillers that render
//! empty, spaces other than the plain one, and private-use characters. Two of them stay where
//! emoji need them: the zero-width joiner between two emoji and a variation selector right after
//! an emoji. A word that mixes Latin, Cyrillic and Greek letters is refused too: their look-alike
//! letters could carry bits as well as hidden characters could.

/// A character that, on its own, shows nothing or changes how the text around it reads. Line
/// breaks and tabs are controls too: texts that may have them let them through themselves.
pub fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            // Soft hyphen, combining grapheme joiner, Arabic letter mark, Arabic number signs.
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{0600}'..='\u{0605}' | '\u{06DD}' | '\u{070F}'
                | '\u{0890}'..='\u{0891}' | '\u{08E2}'
                // Hangul fillers, Khmer inherent vowels, Mongolian selectors and vowel separator.
                | '\u{115F}'..='\u{1160}' | '\u{17B4}'..='\u{17B5}' | '\u{180B}'..='\u{180F}'
                // Spaces that look like the plain one, zero-width characters, direction marks,
                // line and paragraph separators, bidi embeddings and isolates, invisible operators.
                | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200F}' | '\u{2028}'..='\u{202F}'
                | '\u{205F}'..='\u{206F}' | '\u{3000}'
                // Braille blank and Hangul fillers that render empty.
                | '\u{2800}' | '\u{3164}' | '\u{FFA0}'
                // Variation selectors, byte order mark, interlinear annotation, noncharacters.
                | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFF0}'..='\u{FFFB}' | '\u{FDD0}'..='\u{FDEF}'
                | '\u{FFFE}'..='\u{FFFF}'
                // Private use: a font may draw anything there, or nothing.
                | '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{10FFFF}'
                // Format characters of other planes, tags and the selectors above them.
                | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1345F}' | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}'
        )
        || (c as u32 & 0xFFFE) == 0xFFFE
}

/// The first character of `s` that hides or moves text (see [`hidden`]), with the joiner and
/// variation selectors emoji need allowed where they need them; `breaks` lets line breaks and tabs
/// through.
pub fn first_hidden(s: &str, breaks: bool) -> Option<char> {
    let chars: Vec<char> = s.chars().collect();
    (0..chars.len()).find(|&i| !shown(&chars, i, breaks)).map(|i| chars[i])
}

/// Whether `chars[i]` is seen where it is.
fn shown(chars: &[char], i: usize, breaks: bool) -> bool {
    let before = i.checked_sub(1).map(|j| chars[j]);
    let after = chars.get(i + 1).copied();
    match chars[i] {
        '\n' | '\t' => breaks,
        // A joiner between two emoji: 👩‍💻.
        '\u{200D}' => before.is_some_and(|b| emoji(b) || b == '\u{FE0F}') && after.is_some_and(emoji),
        // Emoji presentation right after an emoji (❤️), or a keycap: 1️⃣.
        '\u{FE0F}' => {
            before.is_some_and(emoji)
                || (before.is_some_and(|b| "0123456789#*".contains(b)) && after == Some('\u{20E3}'))
        }
        c => !hidden(c),
    }
}

/// Whether `c` is drawn as an emoji, closely enough for [`first_hidden`]: a joiner or a variation
/// selector next to it changes the picture, so it carries nothing unseen.
fn emoji(c: char) -> bool {
    matches!(
        c,
        '\u{00A9}' | '\u{00AE}' | '\u{203C}' | '\u{2049}' | '\u{2122}' | '\u{2139}'
            | '\u{2194}'..='\u{21AA}' | '\u{231A}'..='\u{23FF}' | '\u{24C2}' | '\u{25AA}'..='\u{25FE}'
            | '\u{2600}'..='\u{27BF}' | '\u{2934}'..='\u{2935}' | '\u{2B05}'..='\u{2B55}' | '\u{3030}'
            | '\u{303D}' | '\u{3297}' | '\u{3299}' | '\u{1F000}'..='\u{1FAFF}'
    )
}

/// `s` without what [`first_hidden`] refuses (line breaks and tabs stay when `breaks`), at most
/// `max` characters: for texts that come from elsewhere (chats, the server) and are only shown.
pub fn cleaned(s: &str, breaks: bool, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    (0..chars.len())
        .filter(|&i| shown(&chars, i, breaks))
        .map(|i| chars[i])
        .take(max)
        .collect()
}

/// The script of a letter, for the three whose letters look alike.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Latin,
    Cyrillic,
    Greek,
}

fn script(c: char) -> Option<Script> {
    match c {
        'a'..='z' | 'A'..='Z' | '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}' => Some(Script::Latin),
        '\u{0400}'..='\u{052F}' | '\u{1C80}'..='\u{1C8F}' | '\u{2DE0}'..='\u{2DFF}' | '\u{A640}'..='\u{A69F}' => {
            Some(Script::Cyrillic)
        }
        '\u{0370}'..='\u{03FF}' | '\u{1F00}'..='\u{1FFF}' => Some(Script::Greek),
        _ => None,
    }
}

/// A word of `s` (a run of letters) with letters of more than one of Latin, Cyrillic and Greek:
/// `pаypal` with a Cyrillic `а`.
pub fn mixed_script_word(s: &str) -> Option<String> {
    s.split(|c: char| !c.is_alphabetic())
        .find(|word| {
            let mut seen = None;
            word.chars().filter_map(script).any(|sc| *seen.get_or_insert(sc) != sc)
        })
        .map(str::to_owned)
}

/// Why a plugin's text `s` is refused, if it is: a hidden character (see [`first_hidden`]; `breaks`
/// lets line breaks and tabs through) or a word of mixed scripts.
pub fn text_problem(s: &str, breaks: bool) -> Option<String> {
    if let Some(c) = first_hidden(s, breaks) {
        return Some(format!("a hidden character U+{:04X}", c as u32));
    }
    mixed_script_word(s).map(|w| format!("a word of mixed scripts: {w:?}"))
}

/// Names a plugin may not take, nor anything that reads as one of them: whatever it shows would
/// pass for the app's own or the service's.
const RESERVED: [&str; 8] = [
    "mostik",
    "мостик",
    "telemost",
    "телемост",
    "yandex",
    "яндекс",
    "system",
    "система",
];

/// Whether a plugin's name reads as the app's, the service's or the system's: it has one of
/// [`RESERVED`] in it after case, spaces, punctuation and look-alike letters and digits are
/// set aside (`M0stik`, `Mоstik` with a Cyrillic `о`, `M o s t i k`).
pub fn reserved_name(name: &str) -> bool {
    let name = skeleton(name);
    RESERVED.iter().any(|word| name.contains(&skeleton(word)))
}

/// `s` in lower case, letters and digits only, each look-alike as the Latin letter it looks like.
fn skeleton(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .map(|c| match c {
            'а' | 'α' => 'a',
            'в' | 'β' => 'b',
            'с' | 'ϲ' => 'c',
            'е' | 'ё' | 'ε' => 'e',
            'н' | 'η' => 'h',
            'і' | 'ї' | 'ι' | '1' | 'l' | '|' => 'i',
            'к' | 'κ' => 'k',
            'м' | 'μ' => 'm',
            'о' | 'ο' | '0' => 'o',
            'р' | 'ρ' => 'p',
            'т' | 'τ' => 't',
            'и' | 'υ' => 'u',
            'у' | 'γ' => 'y',
            'х' | 'χ' => 'x',
            'ѕ' | '5' => 's',
            'я' => 'r',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invisible_characters_are_hidden() {
        for c in [
            '\n',
            '\u{0}',
            '\u{202E}',
            '\u{200B}',
            '\u{200C}',
            '\u{200D}',
            '\u{2066}',
            '\u{FEFF}',
            '\u{E0041}',
            // What the external audit carried a secret in.
            '\u{FE00}',
            '\u{FE0F}',
            '\u{E0100}',
            '\u{E01EF}',
            '\u{00AD}',
            '\u{3164}',
            '\u{115F}',
            '\u{1160}',
            '\u{2800}',
            '\u{180E}',
            '\u{034F}',
            '\u{FFA0}',
            // What forged the consent window: line and paragraph separators.
            '\u{2028}',
            '\u{2029}',
            // Spaces that look like a space.
            '\u{00A0}',
            '\u{2002}',
            '\u{2009}',
            '\u{202F}',
            '\u{205F}',
            '\u{3000}',
            // Private use, noncharacters.
            '\u{E000}',
            '\u{F8FF}',
            '\u{FDD0}',
            '\u{1FFFE}',
            '\u{10FFFD}',
        ] {
            assert!(hidden(c), "{:04X}", c as u32);
        }
        for c in ['a', 'я', ' ', '😀', '–', '«', '\u{0301}', '\u{20E3}'] {
            assert!(!hidden(c), "{:04X}", c as u32);
        }
    }

    #[test]
    fn emoji_keep_their_joiners_and_selectors() {
        for ok in ["👩‍💻", "❤️", "1️⃣", "🏳️‍🌈", "plain text", "line\nbreak"] {
            assert_eq!(first_hidden(ok, true), None, "{ok}");
        }
        // Between letters, or one after another, they carry bits unseen.
        for bad in [
            "a\u{200D}b",
            "a\u{FE0F}",
            "❤\u{FE0F}\u{FE0F}",
            "\u{200D}😀",
            "😀\u{200D}",
            "x\u{FE0E}",
        ] {
            assert!(first_hidden(bad, true).is_some(), "{bad:?}");
        }
        assert_eq!(first_hidden("line\nbreak", false), Some('\n'));
    }

    #[test]
    fn cleaning_drops_only_what_hides() {
        assert_eq!(cleaned("a\u{202E}b\nc\u{E0041}", true, 100), "ab\nc");
        assert_eq!(cleaned("a\nb", false, 100), "ab");
        assert_eq!(cleaned("абвгд", true, 3), "абв");
        assert_eq!(cleaned("👩‍💻 ❤️ a\u{200D}b x\u{FE0F}y", true, 100), "👩‍💻 ❤️ ab xy");
        assert_eq!(cleaned("s\u{FE00}\u{FE01}\u{E0100}ecret", true, 100), "secret");
    }

    #[test]
    fn words_of_mixed_scripts_are_found() {
        assert_eq!(mixed_script_word("p\u{0430}ypal login"), Some("p\u{0430}ypal".into()));
        assert_eq!(mixed_script_word("API-ключ и Telegram-бот, ok"), None);
        assert_eq!(mixed_script_word("Привет, world"), None);
        assert_eq!(mixed_script_word("Ελλάδα"), None);
        assert!(text_problem("Mostik\u{2029}", true).is_some());
        assert!(text_problem("Hello, мир", false).is_none());
    }

    #[test]
    fn names_of_the_app_are_reserved() {
        for name in [
            "Mostik",
            "mostik helper",
            "M0stik",
            "M\u{043E}stik",
            "M o s t i k",
            "Мостик",
            "TELEMOST",
            "Яндекс",
            "System",
        ] {
            assert!(reserved_name(name), "{name}");
        }
        for name in ["Hello", "Spelling", "Орфография", "Most stickers"] {
            assert!(!reserved_name(name), "{name}");
        }
    }
}
