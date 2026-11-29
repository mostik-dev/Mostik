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

/// The script of a letter, for the scripts whose letters look like one another's: Latin and its
/// fullwidth and mathematical styles count as scripts of their own, since they read as Latin.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Latin,
    Cyrillic,
    Greek,
    Armenian,
    Georgian,
    Cherokee,
    Coptic,
    Fullwidth,
    Mathematical,
    LetterLike,
}

fn script(c: char) -> Option<Script> {
    use Script::*;
    Some(match c {
        'a'..='z'
        | 'A'..='Z'
        | '\u{00C0}'..='\u{02AF}'
        | '\u{1D00}'..='\u{1DBF}'
        | '\u{1E00}'..='\u{1EFF}'
        | '\u{2C60}'..='\u{2C7F}'
        | '\u{A720}'..='\u{A7FF}'
        | '\u{AB30}'..='\u{AB6F}' => Latin,
        '\u{0400}'..='\u{052F}' | '\u{1C80}'..='\u{1C8F}' | '\u{2DE0}'..='\u{2DFF}' | '\u{A640}'..='\u{A69F}' => {
            Cyrillic
        }
        '\u{0370}'..='\u{03FF}' | '\u{1F00}'..='\u{1FFF}' => Greek,
        '\u{0530}'..='\u{058F}' | '\u{FB13}'..='\u{FB17}' => Armenian,
        '\u{10A0}'..='\u{10FF}' | '\u{1C90}'..='\u{1CBF}' | '\u{2D00}'..='\u{2D2F}' => Georgian,
        '\u{13A0}'..='\u{13FF}' | '\u{AB70}'..='\u{ABBF}' => Cherokee,
        '\u{2C80}'..='\u{2CFF}' => Coptic,
        '\u{FF21}'..='\u{FF3A}' | '\u{FF41}'..='\u{FF5A}' => Fullwidth,
        '\u{1D400}'..='\u{1D7FF}' => Mathematical,
        '\u{2100}'..='\u{214F}' | '\u{2160}'..='\u{2188}' => LetterLike,
        _ => return None,
    })
}

/// A combining mark: it joins the letter before it and does not part a word.
fn combining(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

/// Whether the letters of `s` (whatever else it has) are of more than one of the scripts that
/// look alike.
pub fn mixed_scripts(s: &str) -> bool {
    let mut seen = None;
    s.chars().filter_map(script).any(|sc| *seen.get_or_insert(sc) != sc)
}

/// A word of `s` (letters and the marks on them) with letters of more than one of the scripts
/// that look alike: `pаypal` with a Cyrillic `а`, `Mօstik` with an Armenian `օ`.
pub fn mixed_script_word(s: &str) -> Option<String> {
    s.split(|c: char| !c.is_alphabetic() && !combining(c))
        .find(|word| mixed_scripts(word))
        .map(str::to_owned)
}

/// The most zero-width joiners and emoji variation selectors one text may have: each one between
/// or after emoji that look the same with it and without could carry a bit.
pub const MAX_EMOJI_JOINERS: usize = 32;

/// A combining mark on a Latin or Cyrillic letter that is written some other way too: Latin
/// letters with marks and `й`, `ё` have forms of their own, so a mark after them could carry a bit
/// unseen. Only the stress mark (`U+0301`) stays, once, on a Cyrillic letter.
fn twin_mark(s: &str) -> Option<char> {
    let chars: Vec<char> = s.chars().collect();
    chars.iter().enumerate().skip(1).find_map(|(i, &c)| {
        if !combining(c) {
            return None;
        }
        let ok = match script(chars[i - 1]) {
            Some(Script::Latin) => false,
            Some(Script::Cyrillic) => c == '\u{0301}',
            _ => !combining(chars[i - 1]) || script(chars[i - 2.min(i)]).is_none(),
        };
        (!ok).then_some(c)
    })
}

/// Why a plugin's text `s` is refused, if it is: a hidden character (see [`first_hidden`]; `breaks`
/// lets line breaks and tabs through), a mark that writes a letter another way, too many emoji
/// joiners, or a word of mixed scripts.
pub fn text_problem(s: &str, breaks: bool) -> Option<String> {
    if let Some(c) = first_hidden(s, breaks) {
        return Some(format!("a hidden character U+{:04X}", c as u32));
    }
    if let Some(c) = twin_mark(s) {
        return Some(format!(
            "a combining mark U+{:04X} on a letter written without it",
            c as u32
        ));
    }
    if s.chars().filter(|c| matches!(c, '\u{200D}' | '\u{FE0F}')).count() > MAX_EMOJI_JOINERS {
        return Some("too many emoji joiners".into());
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
/// [`RESERVED`] in it after case, spaces, punctuation, marks, styles (fullwidth, mathematical)
/// and look-alike letters and digits are set aside (`M0stik`, `Mоstik` with a Cyrillic `о`,
/// `M o s t i k`, `Móstik`, `Мостік`).
pub fn reserved_name(name: &str) -> bool {
    let name = skeleton(name);
    RESERVED.iter().any(|word| name.contains(&skeleton(word)))
}

/// `s` in lower case, letters and digits only, without marks, each styled or look-alike letter as
/// the plain Latin one it looks like. `i`, `u` and the Cyrillic `и`, `і` are one letter here: they
/// differ by a stroke or a dot.
fn skeleton(s: &str) -> String {
    s.chars()
        .map(plain_style)
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric() && !combining(*c))
        .map(|c| match c {
            'а' | 'α' | 'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
            'в' | 'β' => 'b',
            'с' | 'ϲ' | 'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' | 'ⅽ' => 'c',
            'е' | 'ё' | 'ε' | 'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ℯ' => 'e',
            'н' | 'η' | 'ĥ' | 'ħ' => 'h',
            'і'
            | 'ї'
            | 'ι'
            | 'ı'
            | 'ì'..='ï'
            | 'ĩ'
            | 'ī'
            | 'ĭ'
            | 'į'
            | '1'
            | 'l'
            | 'ĺ'
            | 'ļ'
            | 'ľ'
            | 'ł'
            | 'ⅰ'
            | 'ⅼ'
            | 'ℹ'
            | 'и'
            | 'й'
            | 'υ'
            | 'u'
            | 'ù'..='ü'
            | 'ũ'
            | 'ū'
            | 'ŭ'
            | 'ů'
            | 'ű'
            | 'ų'
            | 'ս' => 'i',
            'к' | 'κ' | 'ķ' | 'K' => 'k',
            'м' | 'μ' | 'ⅿ' | 'ℳ' => 'm',
            'о' | 'ο' | '0' | 'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'օ' | 'ℴ' => 'o',
            'р' | 'ρ' => 'p',
            'т' | 'τ' | 'ţ' | 'ť' | 'ŧ' | 'ț' => 't',
            'у' | 'γ' | 'ý' | 'ÿ' | 'ŷ' => 'y',
            'х' | 'χ' => 'x',
            'ѕ' | '5' | 'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
            'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
            'я' => 'r',
            c => c,
        })
        .collect()
}

/// A fullwidth or mathematical letter or digit as the plain one it is a style of.
fn plain_style(c: char) -> char {
    let n = c as u32;
    let shifted = match n {
        0xFF21..=0xFF3A => n - 0xFF21 + 'A' as u32,
        0xFF41..=0xFF5A => n - 0xFF41 + 'a' as u32,
        0xFF10..=0xFF19 => n - 0xFF10 + '0' as u32,
        // Mathematical alphanumerics: styles of A-Z a-z one after another, then digits.
        0x1D400..=0x1D6A3 => {
            let i = (n - 0x1D400) % 52;
            if i < 26 { 'A' as u32 + i } else { 'a' as u32 + i - 26 }
        }
        0x1D7CE..=0x1D7FF => '0' as u32 + (n - 0x1D7CE) % 10,
        _ => return c,
    };
    char::from_u32(shifted).unwrap_or(c)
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

    #[test]
    fn styled_and_marked_names_of_the_app_are_reserved_too() {
        for name in [
            "Мостік",
            "Móstik",
            "Mostık",
            "Ｍｏｓｔｉｋ",
            "𝐌𝐨𝐬𝐭𝐢𝐤",
            "Mօstik",
            "Systēm",
            "Сістема",
            "Mos\u{0301}tik",
        ] {
            assert!(reserved_name(name), "{name}");
        }
    }

    #[test]
    fn letters_written_another_way_are_refused() {
        // й as и with a breve, é as e with an acute: a bit each, unseen.
        assert!(text_problem("и\u{0306}", true).is_some());
        assert!(text_problem("cafe\u{0301}", true).is_some());
        // A stress mark on a Cyrillic vowel is how Russian marks stress.
        assert!(text_problem("за\u{0301}мок", true).is_none());
        assert!(text_problem("за\u{0301}\u{0301}мок", true).is_some());
        // Other scripts keep their marks.
        assert!(text_problem("नमस्ते", true).is_none());
        assert!(mixed_script_word("M\u{0585}stik").is_some());
        assert!(mixed_script_word("p\u{0430}\u{0301}ypal").is_some());
        let many = "👍\u{FE0F}".repeat(MAX_EMOJI_JOINERS + 1);
        assert!(text_problem(&many, true).is_some());
        assert!(text_problem(&"👍\u{FE0F}".repeat(4), true).is_none());
    }
}
