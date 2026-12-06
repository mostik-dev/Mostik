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

use unicode_normalization::UnicodeNormalization;

/// A character that, on its own, shows nothing or changes how the text around it reads. Line
/// breaks and tabs are controls too: texts that may have them let them through themselves.
fn hidden(c: char) -> bool {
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
                // Braille blank and Hangul fillers that render empty, the empty musical note head,
                // the Khitan filler.
                | '\u{2800}' | '\u{3164}' | '\u{FFA0}' | '\u{1D159}' | '\u{16FE4}'
                // Variation selectors, byte order mark, interlinear annotation, noncharacters.
                | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFF0}'..='\u{FFFB}' | '\u{FDD0}'..='\u{FDEF}'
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
fn first_hidden(s: &str, breaks: bool) -> Option<char> {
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

/// `s` without what `first_hidden` refuses (line breaks and tabs stay when `breaks`), at most
/// `max` characters: for texts that come from elsewhere (chats, the server) and are only shown.
pub fn cleaned(s: &str, breaks: bool, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    // Marks that stack up over the lines around (more than three, or on no letter) go too.
    let mut run = 0;
    (0..chars.len())
        .filter(|&i| {
            if !combining(chars[i]) {
                run = 0;
                return shown(&chars, i, breaks);
            }
            if keycap(&chars, i) {
                run = 0;
                return true;
            }
            run += 1;
            let base = i.checked_sub(run).map(|j| chars[j]);
            run <= MAX_MARKS && base.is_some_and(char::is_alphabetic) && shown(&chars, i, breaks)
        })
        .map(|i| chars[i])
        .take(max)
        .collect()
}

/// A text from a plugin as an error quotes it: in quotes, on one line, nothing hidden, at most 64
/// characters.
pub fn quoted(s: &str) -> String {
    format!("{:?}", cleaned(s, false, 64))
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
    MathematicalGreek,
    LetterLike,
    Lisu,
    Enclosed,
    Other(u8),
    /// A rare script past the Basic Multilingual Plane with letters drawn like Latin capitals, too
    /// little known to list which: Lycian, Carian, Old Permic, Osmanya, Elbasan, Caucasian Albanian,
    /// Vithkuqi, Todhri, Old Hungarian, Warang Citi, Mro, Bassa Vah, Medefaidrin, Miao. Each its own.
    Rare(u8),
}

fn script(c: char) -> Option<Script> {
    use Script::*;
    if let Some(id) = rare(c) {
        // Its digits and signs are no letters of it (Osmanya `𐒡` is a digit).
        return c.is_alphabetic().then_some(Rare(id));
    }
    Some(match c {
        'a'..='z'
        | 'A'..='Z'
        | '\u{00C0}'..='\u{02AF}'
        | '\u{1D00}'..='\u{1DBF}'
        | '\u{1E00}'..='\u{1EFF}'
        | '\u{2C60}'..='\u{2C7F}'
        | '\u{A720}'..='\u{A7FF}'
        | '\u{AB30}'..='\u{AB6F}' => Latin,
        '\u{0400}'..='\u{052F}' | '\u{1C80}'..='\u{1C8F}' | '\u{A640}'..='\u{A69F}' => Cyrillic,
        '\u{0370}'..='\u{03FF}' | '\u{1F00}'..='\u{1FFF}' => Greek,
        '\u{0530}'..='\u{058F}' | '\u{FB13}'..='\u{FB17}' => Armenian,
        '\u{10A0}'..='\u{10FF}' | '\u{1C90}'..='\u{1CBF}' | '\u{2D00}'..='\u{2D2F}' => Georgian,
        '\u{13A0}'..='\u{13FF}' | '\u{AB70}'..='\u{ABBF}' => Cherokee,
        '\u{2C80}'..='\u{2CFF}' => Coptic,
        '\u{FF21}'..='\u{FF3A}' | '\u{FF41}'..='\u{FF5A}' => Fullwidth,
        '\u{1D6A8}'..='\u{1D7CB}' => MathematicalGreek,
        '\u{1D400}'..='\u{1D7FF}' => Mathematical,
        '\u{2100}'..='\u{214F}' | '\u{2160}'..='\u{2188}' | '\u{02B0}'..='\u{02FF}' | '\u{2070}'..='\u{209F}' => {
            LetterLike
        }
        '\u{A4D0}'..='\u{A4FF}' => Lisu,
        '\u{2460}'..='\u{24FF}' | '\u{1F100}'..='\u{1F1FF}' => Enclosed,
        // Other scripts with letters that pass for Latin ones: each its own.
        '\u{1400}'..='\u{167F}' | '\u{18B0}'..='\u{18FF}' => Other(0),
        '\u{10400}'..='\u{1044F}' => Other(1),
        '\u{2D30}'..='\u{2D7F}' => Other(2),
        '\u{104B0}'..='\u{104FF}' => Other(3),
        '\u{10450}'..='\u{1047F}' => Other(4),
        '\u{10300}'..='\u{1034F}' => Other(5),
        '\u{16A0}'..='\u{16FF}' => Other(6),
        '\u{1680}'..='\u{169F}' => Other(7),
        '\u{A500}'..='\u{A63F}' => Other(8),
        '\u{10780}'..='\u{107BF}' | '\u{1DF00}'..='\u{1DFFF}' => Latin,
        '\u{1E030}'..='\u{1E08F}' => Cyrillic,
        _ => return None,
    })
}

/// Which of the scripts of [`Script::Rare`] `c` is in, if any.
fn rare(c: char) -> Option<u8> {
    Some(match c {
        '\u{10280}'..='\u{1029F}' => 0,
        '\u{102A0}'..='\u{102DF}' => 1,
        '\u{10350}'..='\u{1037F}' => 2,
        '\u{10480}'..='\u{104AF}' => 3,
        '\u{10500}'..='\u{1052F}' => 4,
        '\u{10530}'..='\u{1056F}' => 5,
        '\u{10570}'..='\u{105BF}' => 6,
        '\u{105C0}'..='\u{105FF}' => 7,
        '\u{10C80}'..='\u{10CFF}' => 8,
        '\u{118A0}'..='\u{118FF}' => 9,
        '\u{16A40}'..='\u{16A6F}' => 10,
        '\u{16AD0}'..='\u{16AFF}' => 11,
        '\u{16E40}'..='\u{16E9F}' => 12,
        '\u{16F00}'..='\u{16F9F}' => 13,
        _ => return None,
    })
}

/// A combining mark: it joins the letter before it and does not part a word. Any visible
/// character of no width of its own: the marks of every script (Latin, Cyrillic, Hebrew, Arabic,
/// Thai…) and the enclosing ones. Hidden characters are not marks: they are refused on their own.
pub fn combining(c: char) -> bool {
    use unicode_width::UnicodeWidthChar;
    !c.is_control() && c.width() == Some(0) && !hidden(c)
}

/// Whether `chars[i]` is the keycap mark of a keycap emoji: `1⃣` or `1️⃣`, on `0`-`9`, `#`, `*`.
fn keycap(chars: &[char], i: usize) -> bool {
    let digit = |j: usize| "0123456789#*".contains(chars[j]);
    chars[i] == '\u{20E3}' && ((i >= 1 && digit(i - 1)) || (i >= 2 && chars[i - 1] == '\u{FE0F}' && digit(i - 2)))
}

/// The most combining marks one letter may carry: more stack over the lines around it.
const MAX_MARKS: usize = 3;

/// Whether the letters of `s` (whatever else it has) are of more than one of the scripts that
/// look alike.
pub fn mixed_scripts(s: &str) -> bool {
    let mut seen = None;
    s.chars()
        .filter(|c| !combining(*c))
        .filter_map(script)
        .any(|sc| *seen.get_or_insert(sc) != sc)
}

/// Whether `a` and `b` both have letters, and every one of them is of one and the same of the
/// scripts that look alike (`орех` and `рф` are; `аррӏе` and `中国`, or `१२३` with no letter, are
/// not).
pub fn one_script(a: &str, b: &str) -> bool {
    let has_letter = |s: &str| s.chars().any(|c| c.is_alphabetic());
    let mut seen = None;
    has_letter(a)
        && has_letter(b)
        && a.chars()
            .chain(b.chars())
            .filter(|c| c.is_alphabetic())
            .all(|c| script(c).is_some_and(|s| !matches!(s, Script::Rare(_)) && *seen.get_or_insert(s) == s))
}

/// Whether `label` (a part of a site's name) is written wholly in letters of other scripts that read
/// as Latin ones: `аррӏе` reads as `apple`, Lisu `ꓮꓑꓑꓡꓰ` as `APPLE`. Not mixed, so [`mixed_scripts`]
/// passes it, yet shown in a window it passes for the Latin name. A Cyrillic, Greek or Armenian
/// letter counts when names are compared as the Latin one it looks like (`к`, so `кино` too); a
/// letter of Lisu, Cherokee or another script drawn after Latin always does. A Latin name with
/// marks (`münchen`) and words with a letter of their own (`пример`, `例え`) are not.
pub fn reads_as_latin(label: &str) -> bool {
    let letters = || label.chars().filter(|c| c.is_alphabetic()).flat_map(char::to_lowercase);
    letters().next().is_some()
        && letters().all(|c| match script(c) {
            Some(Script::Cyrillic | Script::Greek | Script::Armenian) => plain_letter(c).is_ascii(),
            Some(Script::Latin | Script::Georgian) | None => false,
            Some(_) => true,
        })
}

/// A word of `s` (letters and the marks on them) with letters of more than one of the scripts
/// that look alike: `pаypal` with a Cyrillic `а`, `Mօstik` with an Armenian `օ`.
fn mixed_script_word(s: &str) -> Option<String> {
    // Digits do not part a word either: `р0st`, with a Cyrillic `р`, is one.
    s.split(|c: char| !c.is_alphanumeric() && !combining(c))
        .find(|word| mixed_scripts(word))
        .map(str::to_owned)
}

/// The most zero-width joiners and emoji variation selectors one text may have: each one between
/// or after emoji that look the same with it and without could carry a bit.
const MAX_EMOJI_JOINERS: usize = 32;

/// A combining mark that does not belong: on no letter (at the start, on a digit, a space, a sign)
/// or more than [`MAX_MARKS`] on one, where they stack over the lines around; on a Latin letter or
/// on a Cyrillic one other than one stress mark (`U+0301`), where the letter is written another
/// way too and the mark could carry a bit unseen. A keycap (`U+20E3`) stays on `0`-`9`, `#`, `*`.
fn twin_mark(s: &str) -> Option<char> {
    let chars: Vec<char> = s.chars().collect();
    let mut run = 0;
    chars.iter().enumerate().find_map(|(i, &c)| {
        if !combining(c) {
            run = 0;
            return None;
        }
        run += 1;
        let base = i.checked_sub(run).map(|j| chars[j]);
        if keycap(&chars, i) {
            run = 0;
            return None;
        }
        let ok = run <= MAX_MARKS
            && match base {
                None => false,
                Some(b) if !b.is_alphabetic() => false,
                // Scripts whose letters look like Latin ones write their letters with marks as
                // letters of their own (or are styles of letters): a mark could carry a bit there.
                // Other scripts (Hebrew, Arabic, Thai, Devanagari…) need their marks.
                // Rare scripts are not drawn after Latin as a whole: Miao needs its vowel marks.
                Some(b) => match script(b) {
                    Some(Script::Cyrillic) => c == '\u{0301}' && run == 1,
                    Some(Script::Rare(_)) | None => true,
                    Some(_) => false,
                },
            };
        (!ok).then_some(c)
    })
}

/// Why a plugin's text `s` is refused, if it is: a hidden character (see `first_hidden`; `breaks`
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
    if let Some(c) = s.chars().find(|&c| letter_twin(c)) {
        return Some(format!("a letter U+{:04X} that passes for a plain one", c as u32));
    }
    // Its start only: the word is the plugin's, and the reason shows where a notice would.
    mixed_script_word(s).map(|w| format!("a word of mixed scripts: {:?}", w.chars().take(32).collect::<String>()))
}

/// A letter of an extension of Latin or Cyrillic drawn as a plain one (IPA `ɡ` `ɑ` `ɪ`, click
/// letters `ǀ` `ǃ`, small capitals, superscript and subscript letters, the historic Cyrillic
/// variants of `о`, `с`, `т`), or the capital of one (`Ɩ` of `ɩ`, drawn as `I`): next to the plain
/// one it could carry a bit unseen. Letters of living alphabets that look like no plain one
/// (Azerbaijani `ə`, `ɛ`, `ɔ`, `ɓ`) stay.
fn letter_twin(c: char) -> bool {
    small_twin(c) || c.to_lowercase().any(small_twin)
}

fn small_twin(c: char) -> bool {
    matches!(
        c,
        '\u{01C0}'..='\u{01C3}'
            | 'ɑ' | 'ɡ' | 'ɢ' | 'ɩ' | 'ɪ' | 'ɴ' | 'ʀ' | 'ʏ' | 'ʙ' | 'ʜ' | 'ʟ' | 'ʋ' | 'ɾ'
            | '\u{02B0}'..='\u{02B8}'
            | '\u{02E0}'..='\u{02E4}'
            | '\u{1C80}'..='\u{1C88}'
            | '\u{1D00}'..='\u{1D6A}'
            | '\u{1D78}'
            | '\u{1D9B}'..='\u{1DBF}'
            | '\u{2C7C}'..='\u{2C7D}'
            | '\u{FB00}'..='\u{FB06}'
            | '\u{2071}'
            | '\u{207F}'
            | '\u{2090}'..='\u{209C}'
            | '\u{A730}'..='\u{A731}'
            | '\u{A78B}'..='\u{A78C}'
            | '\u{A7AE}'..='\u{A7AF}'
            | '\u{A7F8}'..='\u{A7F9}'
            | '\u{AB30}'..='\u{AB6F}'
            | '\u{10780}'..='\u{107BF}'
            | '\u{1E030}'..='\u{1E08F}'
    )
}

/// Why `text`, a draft a plugin offers, is refused beyond [`text_problem`]: what is sent leaves the
/// machine, so a draft may not carry bits in signs drawn like ASCII ones either (`U+037E` for `;`,
/// `U+2024` for `.`, `U+2011` for `-`, `ː` for `:`). What no check can close stays: the choice of
/// words, their order, a word written in look-alike letters of another script.
pub fn draft_problem(text: &str) -> Option<String> {
    if let Some(problem) = text_problem(text, true) {
        return Some(problem);
    }
    text.chars()
        .find(|&c| ascii_twin(c))
        .map(|c| format!("a sign U+{:04X} drawn like an ASCII one", c as u32))
}

/// A sign drawn like an ASCII one: punctuation of other scripts and blocks that looks the same,
/// and ornaments of the emoji blocks that look like brackets, bars and letters.
fn ascii_twin(c: char) -> bool {
    matches!(
        c,
        '\u{037E}' | '\u{0387}' | '\u{0589}' | '\u{05C3}' | '\u{0660}' | '\u{06F0}' | '\u{02B9}'..='\u{02BC}'
            | '\u{02C2}'..='\u{02C6}' | '\u{02EE}' | '\u{2033}'..='\u{2036}' | '\u{2217}' | '\u{223C}'
            | '\u{27E8}'..='\u{27E9}' | '\u{29F8}'..='\u{29F9}' | '\u{00B4}' | '\u{02BD}' | '\u{02CA}'
            | '\u{0374}'..='\u{0375}' | '\u{055A}' | '\u{058A}' | '\u{2571}'..='\u{2572}' | '\u{27CB}'
            | '\u{27CD}' | '\u{02C8}' | '\u{02CB}' | '\u{02CD}' | '\u{02D0}'..='\u{02D1}'
            | '\u{02D7}' | '\u{02DC}' | '\u{16EB}' | '\u{2010}'..='\u{2012}' | '\u{201A}' | '\u{201B}'
            | '\u{2024}' | '\u{2027}' | '\u{2032}' | '\u{2044}' | '\u{2215}' | '\u{2216}' | '\u{2223}'
            | '\u{2236}' | '\u{2758}'..='\u{275E}' | '\u{2768}'..='\u{2775}' | '\u{23AF}' | '\u{23B8}'..='\u{23B9}'
            | '\u{23D0}' | '\u{2715}' | '\u{25CB}' | '\u{2E31}' | '\u{A789}'..='\u{A78A}' | '\u{FE50}'..='\u{FE6B}'
            | '\u{FF01}'..='\u{FF19}' | '\u{1D7CE}'..='\u{1D7FF}' | '\u{FF1A}'..='\u{FF20}' | '\u{FF3B}'..='\u{FF40}' | '\u{FF5B}'..='\u{FF5E}'
    )
}

/// The signs a plugin's name may have besides letters, digits and marks on them.
const NAME_SIGNS: &str = " -_.,'&()+!?:#/";

/// Why `name`, a plugin's name, is refused beyond [`text_problem`]: a sign other than
/// [`NAME_SIGNS`] (a symbol drawn like a letter, `†` for `t`, an emoji): a name is to read as what
/// it says, and to be compared with the others and the app's own.
pub(crate) fn name_problem(name: &str) -> Option<String> {
    if let Some(c) = name.chars().find(|&c| drawn_after_latin(c)) {
        return Some(format!(
            "a letter U+{:04X} of a script or style drawn after Latin letters, or of a rare script",
            c as u32
        ));
    }
    name.chars()
        .find(|&c| !(c.is_alphanumeric() || combining(c) || NAME_SIGNS.contains(c)))
        .map(|c| {
            format!(
                "a sign U+{:04X}: a name is letters, digits and {NAME_SIGNS:?}",
                c as u32
            )
        })
}

/// A letter of a script or a style whose letters are drawn after Latin ones (Cherokee, Coptic, Lisu,
/// Canadian syllabics, Deseret, Osage and the like; fullwidth, mathematical, enclosed letters) or of the
/// extensions of Latin and Cyrillic for phonetics and old texts, or of a rare script (Lycian
/// `𐊒` is `O`). A name in them reads as the Latin one, and neither [`names_alike`] nor
/// [`reserved_name`] can know every look-alike they have (`ⲘⲞⲤⲦⲒⲔ` in Coptic, `ᎻᎬᏞᏞᎤ` in Cherokee).
fn drawn_after_latin(c: char) -> bool {
    use Script::*;
    matches!(
        script(c),
        Some(
            Cherokee
                | Coptic
                | Fullwidth
                | Mathematical
                | MathematicalGreek
                | LetterLike
                | Lisu
                | Enclosed
                | Other(_)
                | Rare(_)
        )
    ) || matches!(
        c,
        '\u{A720}'..='\u{A7FF}'
            | '\u{AB30}'..='\u{AB6F}'
            | '\u{10780}'..='\u{107BF}'
            | '\u{1DF00}'..='\u{1DFFF}'
            | '\u{1E030}'..='\u{1E08F}'
            | '\u{A640}'..='\u{A69F}'
            | '\u{1C80}'..='\u{1C8F}'
    )
}

/// Whether two plugin names read alike: the same once case, spaces, punctuation, marks, styles,
/// ligatures and letters, digits and signs drawn like Latin letters are set aside (as
/// `reserved_name` does: `HeIper`, `No7es`, `Ma!l`, `Nọtes`), and `rn` read as `m`, `vv` as
/// `w`. Unlike there, `u` stays apart from `i` and `l`: `Pin` and `Pun` differ.
pub fn names_alike(a: &str, b: &str) -> bool {
    // A Greek capital drawn as a Latin one, as that (`ΝΟΤΕ` is `Note`), or as its small letter (`Νέα` is `νέα`).
    [true, false]
        .into_iter()
        .any(|capitals| alike(a, capitals) == alike(b, capitals))
}

/// `s` as [`names_alike`] compares it.
fn alike(s: &str, capitals: bool) -> String {
    let plain: String = compared(s, capitals).map(plain_letter).collect();
    plain.replace("rn", "m").replace("vv", "w")
}

/// The letters, digits and signs of `s` that names are compared by, lower case: composed (`ガ` of
/// `カ` and its mark), ligatures parted, styles plain, signs drawn like letters as those letters and,
/// with `capitals`, the Greek capitals drawn as Latin ones as those. `!` and `|` stand in for an `i`
/// or an `l` well enough to keep, `@` for an `a`, `+` for a `t`.
fn compared(s: &str, capitals: bool) -> impl Iterator<Item = char> + '_ {
    s.nfc()
        .flat_map(unligated)
        .map(plain_style)
        .map(symbol_letter)
        .map(move |c| if capitals { capital_letter(c) } else { c })
        .flat_map(char::to_lowercase)
        // The final sigma is a sigma: `ΝΕΟΣ` is `νέος`.
        .map(|c| if c == 'ς' { 'σ' } else { c })
        .filter(|c| (c.is_alphanumeric() || matches!(c, '!' | '|' | '¡' | '$' | '@' | '+')) && !combining(*c))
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

/// The rows of Mostik's sidebar that a plugin's own chat is shown beside, in each language.
const OWN_ROWS: [&str; 4] = ["Threads", "Треды", "Drafts & sent", "Черновики и отправленные"];

/// Whether a plugin's name reads as one of Mostik's own rows beside which its chat is shown (`Threads`,
/// `Drafts & sent`): its chat would pass for that row.
pub(crate) fn own_row_name(name: &str) -> bool {
    OWN_ROWS.iter().any(|row| names_alike(name, row))
}

/// Whether a name (a plugin's, an AI agent's) reads as the app's, the service's or the system's: it has one of
/// [`RESERVED`] in it after case, spaces, punctuation, marks, styles (fullwidth, mathematical,
/// small capitals) and look-alike letters and digits are set aside (`M0stik`, `Mоstik` with a
/// Cyrillic `о`, `M o s t i k`, `Móstik`, `Мостік`, `ᴍᴏsᴛɪᴋ`). A letter of no known look-alike
/// counts as any letter, up to two in one word in place of letters that have one (the `л` of
/// `телемост` has none: an `л` there is no unknown): a list cannot hold every look-alike there is.
pub fn reserved_name(name: &str) -> bool {
    // A Greek capital drawn as a Latin one, as that or as its small letter.
    [true, false].into_iter().any(|capitals| {
        let name = skeleton(name, capitals);
        RESERVED.iter().any(|word| {
            let word = skeleton(word, false);
            name.windows(word.len()).any(|window| {
                let unknown = window
                    .iter()
                    .zip(&word)
                    .filter(|(a, b)| a.is_none() && b.is_some())
                    .count();
                unknown <= 2
                    && window
                        .iter()
                        .zip(&word)
                        .all(|(a, b)| a.is_none() || b.is_none() || a == b)
            })
        })
    })
}

/// `s` as plain Latin: lower case, letters and digits only, without marks, each styled or
/// look-alike letter as the Latin one it looks like, `None` for a letter of no known look-alike.
/// `i`, `l`, `u` and the Cyrillic `и`, `і` are one letter here: they differ by a stroke or a dot.
fn skeleton(s: &str, capitals: bool) -> Vec<Option<char>> {
    compared(s, capitals)
        .map(|c| {
            // `i`, `l` and `u` are one letter here: they differ by a stroke or a dot.
            let plain = match plain_letter(c) {
                'u' => 'i',
                plain => plain,
            };
            plain.is_ascii().then_some(plain)
        })
        .fold(Vec::new(), |mut out, c| {
            // `rn` reads as `m`, `vv` as `w`.
            match (out.last(), c) {
                (Some(Some('r')), Some('n')) => *out.last_mut().unwrap() = Some('m'),
                (Some(Some('v')), Some('v')) => *out.last_mut().unwrap() = Some('w'),
                _ => out.push(c),
            }
            out
        })
}

/// A letter, digit or sign as the plain Latin letter it is drawn like (`а`, `α`, `4`, `@` as `a`;
/// `1`, `l`, `!`, `ı` as `i`; `ụ`, `и` as `u`; `ȯ`, `ѐ` as the letter under their marks, then as
/// that), lower case; any other as it is.
fn plain_letter(c: char) -> char {
    match base_letter(c) {
        'а' | 'α' | '4' | '@' | 'ᴀ' | 'ⱥ' => 'a',
        'в' | 'β' | 'ʙ' | 'ƀ' | 'ƃ' | 'ɓ' => 'b',
        'с' | 'ϲ' | 'ⅽ' | 'ᴄ' | 'ƈ' | 'ȼ' | 'ҫ' => 'c',
        'ԁ' | 'ᴅ' | 'đ' | 'ɗ' | 'ɖ' | 'ƌ' | 'ȡ' => 'd',
        'ƒ' => 'f',
        'ԍ' | 'ց' | 'ɡ' | 'ɠ' | 'ǥ' => 'g',
        'е' | '3' | 'є' | 'ε' | 'ℯ' | 'ᴇ' | 'ɇ' | 'ҽ' | 'ҿ' => 'e',
        'н' | 'һ' | 'η' | 'հ' | 'ħ' | 'ʜ' | 'ɦ' | 'ɧ' | 'ⱨ' | 'ң' | 'ӈ' | 'ӊ' | 'ԩ' | 'ћ' | 'ђ' => 'h',
        'і' | 'ӏ' | 'ι' | 'ı' | '𝚤' | 'ɪ' | '1' | 'l' | 'ł' | 'ʟ' | 'լ' | 'ⅰ' | 'ⅼ' | 'ℹ' | '!' | '|' | '¡' | 'ɨ'
        | 'ɩ' | 'ƚ' | 'ɫ' | 'ɬ' | 'ɭ' | 'ȴ' => 'i',
        'и' | 'υ' | 'u' | 'ս' | 'ᴜ' | 'ʉ' => 'u',
        'ј' | 'ϳ' | 'ᴊ' | '𝚥' | 'ɉ' | 'ʝ' | 'ȷ' => 'j',
        'к' | 'қ' | 'κ' | 'K' | 'ᴋ' | 'ƙ' | 'ⱪ' | 'ҡ' | 'ҟ' | 'ҝ' | 'ӄ' | 'ԟ' => 'k',
        'м' | 'μ' | 'ⅿ' | 'ℳ' | 'ᴍ' | 'ɱ' | 'ӎ' => 'm',
        'ո' | 'ɴ' | 'ɲ' | 'ɳ' | 'ƞ' | 'ȵ' | 'ŋ' => 'n',
        'о' | 'ө' | 'ο' | '0' | 'ø' | 'օ' | 'ℴ' | 'ᴏ' | 'ɵ' => 'o',
        'р' | 'ρ' | 'ᴘ' | 'ƥ' | 'ᵽ' | 'ҏ' => 'p',
        'ԛ' | 'զ' | 'ɋ' | 'ʠ' => 'q',
        'ʀ' | 'я' | 'ɍ' | 'ɽ' | 'ɼ' => 'r',
        'ѕ' | '5' | '$' | 'ꜱ' | 'ʂ' | 'ȿ' => 's',
        'т' | 'τ' | '7' | '+' | 'ŧ' | 'ᴛ' | 'ƭ' | 'ʈ' | 'ƫ' | 'ȶ' | 'ⱦ' | 'ҭ' => 't',
        'ᴠ' | 'ν' | 'ѵ' | 'ʋ' | 'ⱱ' | 'ⱴ' => 'v',
        'ԝ' | 'ᴡ' | 'ω' | 'ѡ' | 'ⱳ' => 'w',
        'х' | 'χ' | 'ҳ' | 'ӽ' | 'ӿ' => 'x',
        'у' | 'ү' | 'ұ' | 'γ' | 'ʏ' | 'ƴ' | 'ɏ' => 'y',
        'ᴢ' | 'ƶ' | 'ȥ' | 'ʐ' | 'ʑ' | 'ⱬ' => 'z',
        c => c,
    }
}

/// A Latin, Cyrillic or Greek letter with marks as the letter under them (`ȯ` as `o`, `ѐ` as `е`,
/// `ά` as `α`); any other character as it is. Letters of other scripts stay whole: a Hangul
/// syllable is no letter with marks.
fn base_letter(c: char) -> char {
    if !matches!(script(c), Some(Script::Latin | Script::Cyrillic | Script::Greek)) {
        return c;
    }
    let mut base = None;
    unicode_normalization::char::decompose_canonical(c, |part| {
        base.get_or_insert(part);
    });
    base.unwrap_or(c)
}

/// A Greek capital drawn as a Latin one whose small letter is not (`Ν` as `N`, though `ν` reads
/// as `v`; `Ύ` as `Y`); any other character as it is.
fn capital_letter(c: char) -> char {
    match base_letter(c) {
        'Ν' => 'N',
        'Υ' => 'Y',
        'Ζ' => 'Z',
        c => c,
    }
}

/// A Latin ligature as the letters it joins (`ﬁ` as `fi`); any other character as it is.
fn unligated(c: char) -> Vec<char> {
    match c {
        'ﬀ' => vec!['f', 'f'],
        'ﬁ' => vec!['f', 'i'],
        'ﬂ' => vec!['f', 'l'],
        'ﬃ' => vec!['f', 'f', 'i'],
        'ﬄ' => vec!['f', 'f', 'l'],
        'ﬅ' | 'ﬆ' => vec!['s', 't'],
        c => vec![c],
    }
}

/// A sign drawn like a letter as that letter (`†` as `t`, `○` as `o`): a name that has one is not
/// to read apart from the name it imitates.
fn symbol_letter(c: char) -> char {
    match c {
        '×' | '✕' | '✖' => 'x',
        '†' | '‡' => 't',
        '│' | '∣' | '❘' => 'l',
        '○' | '◯' | '°' => 'o',
        '€' => 'e',
        '¥' => 'y',
        '§' => 's',
        '¢' | '©' => 'c',
        '®' => 'r',
        '∂' => 'd',
        '∩' => 'n',
        '∪' => 'u',
        c => c,
    }
}

/// A letter of Lisu or a superscript one as the Latin letter it looks like.
fn look_alike_letter(c: char) -> char {
    match c {
        'ꓮ' | 'ᵃ' | 'ᴬ' => 'a',
        'ꓐ' | 'ᵇ' | 'ᴮ' => 'b',
        'ꓚ' | 'ᶜ' => 'c',
        'ꓓ' | 'ᵈ' | 'ᴰ' => 'd',
        'ꓰ' | 'ᵉ' | 'ᴱ' => 'e',
        'ꓝ' | 'ᶠ' => 'f',
        'ꓖ' | 'ᵍ' | 'ᴳ' => 'g',
        'ꓧ' | 'ʰ' | 'ᴴ' => 'h',
        'ꓲ' | 'ⁱ' | 'ᴵ' => 'i',
        'ꓙ' | 'ʲ' | 'ᴶ' => 'j',
        'ꓗ' | 'ᵏ' | 'ᴷ' => 'k',
        'ꓡ' | 'ˡ' | 'ᴸ' => 'l',
        'ꓟ' | 'ᵐ' | 'ᴹ' => 'm',
        'ꓠ' | 'ⁿ' | 'ᴺ' => 'n',
        'ꓳ' | 'ᵒ' | 'ᴼ' => 'o',
        'ꓑ' | 'ᵖ' | 'ᴾ' => 'p',
        'ꓣ' | 'ʳ' | 'ᴿ' => 'r',
        'ꓢ' | 'ˢ' => 's',
        'ꓔ' | 'ᵗ' | 'ᵀ' => 't',
        'ꓴ' | 'ᵘ' | 'ᵁ' => 'u',
        'ꓦ' | 'ᵛ' | 'ⱽ' => 'v',
        'ꓪ' | 'ʷ' | 'ᵂ' => 'w',
        'ꓫ' | 'ˣ' => 'x',
        'ꓬ' | 'ʸ' => 'y',
        'ꓜ' | 'ᶻ' => 'z',
        c => c,
    }
}

/// A fullwidth or mathematical letter or digit as the plain one it is a style of.
fn plain_style(c: char) -> char {
    let n = c as u32;
    let shifted = match n {
        0xFF21..=0xFF3A => n - 0xFF21 + 'A' as u32,
        0xFF41..=0xFF5A => n - 0xFF41 + 'a' as u32,
        0xFF10..=0xFF19 => n - 0xFF10 + '0' as u32,
        // Mathematical alphanumerics: styles of A-Z a-z one after another, then digits.
        // The dotless i and j of the mathematical italics.
        0x1D6A4 => 'i' as u32,
        0x1D6A5 => 'j' as u32,
        0x1D400..=0x1D6A3 => {
            let i = (n - 0x1D400) % 52;
            if i < 26 { 'A' as u32 + i } else { 'a' as u32 + i - 26 }
        }
        0x1D7CE..=0x1D7FF => '0' as u32 + (n - 0x1D7CE) % 10,
        // Mathematical Greek: five styles of 58, capitals then small letters.
        0x1D6A8..=0x1D7C9 => {
            const CAPITALS: &str = "ΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡϴΣΤΥΦΧΨΩ";
            const SMALL: &str = "αβγδεζηθικλμνξοπρςστυφχψω";
            let i = ((n - 0x1D6A8) % 58) as usize;
            let letter = match i {
                0..=24 => CAPITALS.chars().nth(i),
                26..=50 => SMALL.chars().nth(i - 26),
                _ => None,
            };
            return letter.unwrap_or(c);
        }
        // Circled, parenthesized, squared and negative letters; regional indicators.
        0x24B6..=0x24CF => n - 0x24B6 + 'A' as u32,
        0x24D0..=0x24E9 => n - 0x24D0 + 'a' as u32,
        0x249C..=0x24B5 => n - 0x249C + 'a' as u32,
        0x1F110..=0x1F129 | 0x1F130..=0x1F149 | 0x1F150..=0x1F169 | 0x1F170..=0x1F189 => {
            (n - 0x1F110) % 32 % 26 + 'A' as u32
        }
        0x1F1E6..=0x1F1FF => n - 0x1F1E6 + 'A' as u32,
        _ => return look_alike_letter(c),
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
        // Three marks stay on a letter, the rest go, of any script; a keycap stays whole.
        let count = |s: &str| cleaned(s, true, 100).chars().count();
        assert_eq!(count("x\u{0300}\u{0300}\u{0300}\u{0300}\u{0300}y"), 5);
        assert_eq!(count("x\u{0E31}\u{0E31}\u{0E31}\u{0E31}\u{0E31}"), 4);
        assert_eq!(count("Ἀ\u{0300}"), 2);
        assert_eq!(cleaned("\u{0300}\u{0301}ab", true, 100), "ab");
        assert_eq!(
            cleaned("1\u{FE0F}\u{20E3} #\u{20E3}", true, 100),
            "1\u{FE0F}\u{20E3} #\u{20E3}"
        );
        // A mark that is hidden goes whatever it sits on.
        assert_eq!(cleaned("a\u{034F}b", false, 100), "ab");
        assert_eq!(quoted(&format!("a\u{202E}\n{}", "b".repeat(100))).len(), 66);
    }

    #[test]
    fn words_of_mixed_scripts_are_found() {
        assert_eq!(mixed_script_word("p\u{0430}ypal login"), Some("p\u{0430}ypal".into()));
        for ok in [
            "API-ключ и Telegram-бот, ok",
            "Привет, world",
            "Ελλάδα",
            "Win10 COVID-19",
        ] {
            assert_eq!(mixed_script_word(ok), None, "{ok}");
        }
        // A letter of another look-alike script, a digit inside a word, a mark on a letter.
        for bad in [
            "M\u{0585}stik",
            "p\u{0430}\u{0301}ypal",
            "yꓮndex",
            "yande\u{157D}",
            "m\u{1042C}stik",
            "g\u{2D54}\u{2D54}gle",
            "\u{0440}0st",
            "𝗠\u{1D6B8}",
        ] {
            assert!(mixed_script_word(bad).is_some(), "{bad}");
        }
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
            // Styles, marks and look-alike letters, digits and signs.
            "Мостік",
            "Móstik",
            "Mostık",
            "Ｍｏｓｔｉｋ",
            "𝐌𝐨𝐬𝐭𝐢𝐤",
            "Mօstik",
            "Systēm",
            "Сістема",
            "Mos\u{0301}tik",
            "ᴍᴏsᴛɪᴋ",
            "Mostịk",
            "𝐌𝐨𝐬𝐭𝚤𝐤",
            "Мостӏк",
            "Сӏстема",
            "Тєлемост",
            "Систєма",
            "Яндєкс",
            "Mos\u{0483}tik",
            "ꓟꓳꓢꓔꓲꓗ",
            "MꓳSꓔꓲK",
            "Ⓜⓞⓢⓣⓘⓚ",
            "🅼🅾🆂🆃🅸🅺",
            "ᵐᵒˢᵗⁱᵏ",
            "Мост!к",
            "Мост|к",
            "ꓔꓰꓡꓰꓟꓳꓢꓔ",
            "𝝡𝝤𝗦𝝩𝝞𝝟",
            "Mo$tik",
            "$ystem",
            "Мо$тик",
            "T3l3m0st",
            "Y4nd3x",
            "Telernost",
            "Rnostik",
            "Systern",
            "Y@ndex",
            "Mos+ik",
            "Sys+em",
            "Систем@",
            "Mos7ik",
            "7elemost",
            "MᴼsᵀᴵK",
            "TᴱLᴱMᴼsT",
            "YᴬNᴰᴱX",
            "Mo\u{FB06}ik",
            "Telemo\u{FB06}",
            "Sy\u{FB06}em",
            "Yande×",
            "Mos†ik",
            "Sys†em",
            "Te│emost",
            "M○stik",
            "T€lemost",
            "¥andex",
            "М○стик",
            "Сис†ема",
            "Янд€кс",
            // Letters with marks of no list, and of a stroke or tail: as the letters under them.
            "Mȯṡṫik",
            "Телѐмӧст",
            "Яндѐкҫ",
            "Мӧҫҭик",
            // Letters of no known look-alike in place of two that have one, past the `л` that has none.
            "Желемжст",
        ] {
            assert!(reserved_name(name), "{name}");
        }
        // A name of other letters is no reserved one of the same length.
        for name in [
            "Hello",
            "Spelling",
            "Орфография",
            "Most stickers",
            "插件名称插件",
            "ありがとう写真",
            "Ελληνικά",
            "Погода",
            "Mosaic",
            "Return",
            "Learning notes",
            "Calculator 7",
            // Three of them.
            "Жежжмжст",
            "C++ helper",
            // AI agents a runner names.
            "Claude",
            "Codex",
            "Cursor",
            "Gemini",
        ] {
            assert!(!reserved_name(name), "{name}");
        }
    }

    #[test]
    fn marks_and_letters_written_another_way_are_refused() {
        let many = "👍\u{FE0F}".repeat(MAX_EMOJI_JOINERS + 1);
        for bad in [
            "Mostik\u{2029}",
            // й as и with a breve, é as e with an acute: a bit each, unseen.
            "и\u{0306}",
            "cafe\u{0301}",
            "за\u{0301}\u{0301}мок",
            "α\u{0301}",
            // A Cyrillic letter takes only the stress mark, the letters above it included.
            "а\u{2DE0}",
            // Marks on no letter, or stacked, of any script.
            "\u{0300}abc",
            "1\u{0300}\u{0300}",
            "!\u{0301}",
            "ᎠᎠ\u{0300}\u{0300}\u{0300}\u{0300}",
            "ก\u{0E31}\u{0E34}\u{0E47}\u{0E48}",
            "ب\u{064B}\u{064C}\u{064D}\u{064E}",
            "o\u{FB03}ce",
            &many,
            // The capital of `ɩ`, drawn as `I`; a Latin word with Lycian `OST` in it.
            "A\u{0196}",
            "M\u{10292}\u{10296}\u{10297}ik",
            // Lycian and Carian in one word.
            "\u{10292}\u{102A0}",
        ] {
            assert!(text_problem(bad, true).is_some(), "{bad:?}");
        }
        // A stress mark on a Cyrillic vowel is how Russian marks stress; other scripts keep their
        // marks; keycaps stay.
        for ok in [
            "Hello, мир",
            "за\u{0301}мок",
            "नमस्ते",
            "סֽ",
            // Marks of Miao and Hanifi Rohingya.
            "\u{16F00}\u{16F8F}",
            "\u{10D00}\u{10D24}",
            "1\u{FE0F}\u{20E3} #\u{20E3}",
            &"👍\u{FE0F}".repeat(4),
        ] {
            assert_eq!(text_problem(ok, true), None, "{ok}");
        }
    }

    #[test]
    fn drafts_carry_no_bits_in_signs_drawn_like_ascii() {
        // Signs and letters drawn as plain ones, digits drawn in another style.
        for bad in [
            "Ok\u{037E} see you at 10\u{2024}",
            "e\u{2011}mail",
            "10\u{02D0}00",
            "a\u{201A} b",
            "Bi\u{0261} sm\u{0251}ll",
            "he\u{01C0}\u{01C0}o",
            "cla\u{A731}s",
            "\u{A730}ine",
            "bi\u{0262} news",
            "\u{A7AE}n time",
            "Mʳ Smith",
            "x\u{2090}",
            "в\u{1C82}т",
            "\u{1C83}лово",
            "a \u{2217} b",
            "x \u{223C} y",
            "5\u{2033}",
            "a \u{A78A} b",
            "a\u{29F8}b",
            "2\u{02C6}3",
            "\u{27E8}tag\u{27E9}",
            "в 1\u{1D7E2}:00",
            "#202\u{1D7E8}",
            "5\u{FF10}0",
            "don\u{00B4}t",
            "a\u{2036}b",
            "a\u{2571}b",
            "\u{2C7C}",
        ] {
            assert!(draft_problem(bad).is_some(), "{bad}");
        }
        // Honest drafts of any language pass.
        for ok in [
            "Встреча в 10:00, «как договорились», №5, 50 € (≈ 5000 ₽)…",
            "Hello, world! a, b; c. 1️⃣ 👍",
            "Созвон в 10:00, OK? Проверь HTTP-заголовки, порт TCP 443, подробности на ya.ru",
            "Fixed the bug с логином, meeting with Ivan у входа",
            "Температура \u{2212}5 °C, ¿Qué tal? ¡Hola! 100 ₴, 500 ₸ ‹a›",
            "你好。مرحبا، Salam, necəsən? Ɛte sɛn?",
            "line one\nline two",
            "2+2=4, @anna, x^2 > 1, a*b ~ c, \"quoted\" <tag> a/b",
            "Кот сидит на окне",
        ] {
            assert_eq!(draft_problem(ok), None, "{ok}");
        }
    }

    #[test]
    fn a_name_is_letters_digits_and_a_few_signs() {
        assert!(own_row_name("threads") && own_row_name("Треды") && own_row_name("Drafts & Sent"));
        assert!(own_row_name("Threȧds") && own_row_name("Thṛeads") && own_row_name("Трѐды"));
        assert!(!own_row_name("Thread digest"));
        for name in ["Mos†ik", "Stats 📊", "A|B", "Price $"] {
            assert!(name_problem(name).is_some(), "{name}");
        }
        // Scripts and styles drawn after Latin letters, which no list of look-alikes covers in full.
        for name in [
            "ⲘⲞⲤⲦⲒⲔ",
            "ᎻᎬᏞᏞᎤ",
            "ꓠꓳꓔꓰꓢ",
            "𐐣𐐧𐐁𐐂",
            "Ｎｏｔｅｓ",
            "𝐍𝐨𝐭𝐞𝐬",
            "Ⓝotes",
            "yandeꭓ",
            "Noteꜱ",
            // Lycian `OST`.
            "\u{10292}\u{10296}\u{10297}",
        ] {
            assert!(name_problem(name).is_some(), "{name}");
        }
        for name in [
            "Hello",
            "C++ helper",
            "Погода: завтра",
            "Notes (beta) #2",
            "R&D tools",
            "Café",
            "हिन्दी",
            // Small kana past the Basic Multilingual Plane; Hanifi Rohingya; Arabic Extended-C.
            "\u{1B155}",
            "\u{10D00}\u{10D01}",
            "\u{10EC2}",
        ] {
            assert_eq!(name_problem(name), None, "{name}");
        }
    }

    #[test]
    fn site_names_in_letters_that_read_as_latin_are_told() {
        for label in ["ԍооԍӏе", "νεωѕ", "ωωω", "аррӏе", "ꓮꓑꓑꓡꓰ"] {
            assert!(reads_as_latin(label), "{label}");
        }
        for label in ["пример", "münchen", "ελλάδα"] {
            assert!(!reads_as_latin(label), "{label}");
        }
        assert!(text_problem("yandeꭓ", false).is_some());
    }

    #[test]
    fn letters_of_one_script_are_told() {
        assert!(one_script("орех", "рф"));
        assert!(one_script("ελλάδα", "ελ"));
        assert!(!one_script("аррӏе", "中国"));
        assert!(!one_script("аррӏе", "ελ"));
        assert!(!one_script("аррӏе", "१२३"));
        assert!(!one_script("аррӏе", "مصر"));
        // Two rare scripts are not one: Lycian and Phoenician. A digit of one is no letter of it.
        assert!(!one_script("\u{10292}", "\u{10900}"));
        assert!(!mixed_scripts("item\u{104A1}"));
    }

    #[test]
    fn names_that_read_alike_are_found() {
        for (a, b) in [
            ("Translator", "Tr\u{0430}nslator"),
            ("Hello", "HELLO"),
            ("Summary", "Sumrnary"),
            ("Weather", "VVeather"),
            ("Translator", "Translat0r"),
            ("Mail", "Mai1"),
            ("Hᴱllo", "Hello"),
            ("Fa\u{FB06}", "Fast"),
            ("O\u{FB03}ce", "Office"),
            ("†ranslator", "Translator"),
            ("HeIper", "Helper"),
            ("No7es", "Notes"),
            ("No+es", "Notes"),
            ("Ma!l", "Mail"),
            ("N\u{1ECD}tes", "Notes"),
            ("Опр\u{04E9}с", "Опрос"),
            ("Свод\u{049B}а", "Сводка"),
            ("Nȯtes", "Notes"),
            ("ΝΟΤΕ", "Note"),
            ("ϹΟΡΥ", "Copy"),
            ("ΖΑΡ", "Zap"),
            // A Greek name in capitals is the same name in small letters.
            ("ΝΈΑ", "νέα"),
            ("ΥΛΗ", "ΎΛΗ"),
            ("ΝΕΟΣ", "νέος"),
            // Letters of a stroke, hook or tail.
            ("Ƙeyboard", "Keyboard"),
            ("Сводҡа", "Сводка"),
            ("Отчёҭ", "Отчет"),
            // One spelling composed, the other not.
            ("ガイド", "カ\u{3099}イト\u{3099}"),
            ("한국", "\u{1112}\u{1161}\u{11AB}\u{1100}\u{116E}\u{11A8}"),
        ] {
            assert!(names_alike(a, b), "{a} {b}");
        }
        for (a, b) in [
            ("Hello", "Help"),
            ("Pin", "Pun"),
            ("Fun", "Fin"),
            ("Sum", "Sim"),
            ("Bill", "Bull"),
            ("插件", "名称"),
            ("한국", "할국"),
        ] {
            assert!(!names_alike(a, b), "{a} {b}");
        }
    }
}
