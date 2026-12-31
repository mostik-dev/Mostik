//! A text too long for one message, cut into parts that each go as a message of their own, the
//! way the web client sends it (`enableLongMessageChunking`): a part ends where the text breaks
//! (a blank line, a line, a sentence, a word) and keeps mentions, links and inline code whole; code
//! cut in two is closed in one part and opened again in the next.

use crate::markup::{Mentionable, Next, Pattern};

/// Length as a web page counts it: UTF-16 code units.
pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// The fence that closes a code block cut at the end of a part.
const CLOSE: &str = "```";

/// A code block, as [`crate::markup::parse_blocks`] finds it: byte offsets of its opening fence,
/// of its code (after the opening line), of its closing fence and of the end of that.
#[derive(Debug)]
struct Fence {
    open: usize,
    body: usize,
    close: usize,
    end: usize,
}

impl Fence {
    /// The opening line a part that goes on with the block starts with: the fence with its
    /// language, if it has one.
    fn opener<'a>(&self, text: &'a str) -> &'a str {
        &text[self.open..self.body]
    }
}

fn fences(text: &str) -> Vec<Fence> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(start) = text[from..].find("```").map(|i| from + i) {
        let Some(close) = text[start + 3..].find("```").map(|i| start + 3 + i) else {
            break;
        };
        // "```" and a newline, or "```lang" and a newline: the code starts after it.
        let line_end = text[start + 3..close].find('\n').map(|i| start + 3 + i);
        let body = match line_end {
            Some(nl) if !text[start + 3..nl].contains(char::is_whitespace) => nl + 1,
            _ => start + 3,
        };
        out.push(Fence {
            open: start,
            body,
            close,
            end: close + 3,
        });
        from = close + 3;
    }
    out
}

/// Byte ranges of the text, `start..end`, in the order of their starts.
type Ranges = Vec<(usize, usize)>;

/// `ranges` with each end the farthest so far, for [`inside`]: a link or an address that goes over a
/// code block overlaps what is found in it after the block.
fn reaching(ranges: &Ranges) -> Ranges {
    let mut far = 0;
    ranges
        .iter()
        .map(|&(start, end)| {
            far = far.max(end);
            (start, far)
        })
        .collect()
}

/// Whether byte `at` is inside one of `ranges`, not at its edge. Their ends must not go back.
fn inside(ranges: &Ranges, at: usize) -> bool {
    let before = ranges.partition_point(|&(start, _)| start < at);
    before > 0 && at < ranges[before - 1].1
}

/// What a cut must not go through, outside code blocks: mentions of people and chats (as `who`
/// knows them, or `@<guid>`), `[caption](address)` links, bare addresses, and `` `code` ``, which
/// may span lines, as in [`crate::markup`]. Byte ranges, in order, and those of the code apart.
fn kept_whole(text: &str, fences: &[Fence], who: &Mentionable) -> (Ranges, Ranges) {
    let (mut out, mut code) = (Vec::new(), Vec::new());
    let mut fence = fences.iter().peekable();
    let mut links = Links::new(text);
    let mut i = 0;
    let mut prev = '\0';
    while i < text.len() {
        if let Some(f) = fence.peek()
            && i >= f.open
        {
            i = f.end;
            prev = '`';
            fence.next();
            continue;
        }
        let rest = &text[i..];
        let mention = (rest.starts_with('@') && !prev.is_alphanumeric())
            .then(|| who.find(&rest[1..]))
            .flatten();
        let len = if let Some((_, len)) = mention {
            Some(1 + len)
        } else if rest.starts_with('`') && !rest.starts_with("```") {
            let len = rest[1..].find('`').map(|j| j + 2);
            if let Some(n) = len {
                code.push((i, i + n));
            }
            len
        } else if rest.starts_with('[') {
            links.len_at(i)
        } else if ["http://", "https://"].iter().any(|p| rest.starts_with(p)) {
            Some(rest.find(char::is_whitespace).unwrap_or(rest.len()))
        } else {
            None
        };
        match len {
            Some(n) if n > 1 => {
                out.push((i, i + n));
                // Another mention may follow one at once, as in `map_mentions`.
                prev = match mention {
                    Some(_) => '\0',
                    None => rest[..n].chars().next_back().unwrap_or('\0'),
                };
                i += n;
            }
            _ => {
                prev = rest.chars().next().unwrap_or('\0');
                i += prev.len_utf8();
            }
        }
    }
    (out, code)
}

/// The `[caption](address)` links of a text, each on one line, asked for from its start to its end.
struct Links<'a> {
    text: &'a str,
    line: Next,
    mid: Next,
    close: Next,
}

impl<'a> Links<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            line: Next::new(Pattern::Str("\n")),
            mid: Next::new(Pattern::Str("](")),
            close: Next::new(Pattern::Str(")")),
        }
    }

    /// Length of the link whose `[` is at byte `i`.
    fn len_at(&mut self, i: usize) -> Option<usize> {
        let line_end = self.line.at(self.text, i).unwrap_or(self.text.len());
        let mid = self.mid.at(self.text, i).filter(|&mid| mid < line_end)?;
        let close = self.close.at(self.text, mid + 2).filter(|&close| close < line_end)?;
        Some(close + 1 - i)
    }
}

/// The longest a text of one message may be, in UTF-16 code units, as the web client counts it
/// (`messageLengthLimit`): a longer one goes in parts.
pub const MESSAGE_LIMIT: usize = 4096;

/// The longest text the web client sends at all, in parts or not: Telemost refuses a much longer
/// one anyway (`message too big`).
pub const TEXT_MAX: usize = 40_000;

/// How far a hard cut goes back to keep a character whole: farther than that it is not one
/// character but a run of accents or joiners, and is cut anyway.
const MAX_BACK: usize = 32;

/// A flag letter: two of them make one flag.
fn regional(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

/// Whether `next` belongs to the same character as `prev` on screen: an emoji with its modifier or
/// joiner, a letter with its accent. A cut between them would break it. Flags are counted apart.
fn joins(prev: char, next: char) -> bool {
    let extends = |c: char| {
        matches!(c,
            '\u{200D}' | '\u{FE0E}' | '\u{FE0F}' | '\u{20E3}'
            | '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}' | '\u{1F3FB}'..='\u{1F3FF}' | '\u{E0020}'..='\u{E007F}')
    };
    extends(next) || prev == '\u{200D}'
}

/// `cut` moved back, not past `pos`, so that it does not split a character on screen: an emoji
/// from its modifier, a letter from its accent, a flag in two.
fn whole_char_cut(text: &str, pos: usize, mut cut: usize) -> usize {
    let start = cut;
    // Flag letters pair from the start of their run: an odd number before the cut means the cut
    // halves a flag.
    if text[cut..].chars().next().is_some_and(regional) {
        let run = text[pos..cut].chars().rev().take_while(|c| regional(*c)).count();
        if run % 2 == 1 && cut - 4 > pos {
            cut -= 4;
        }
    }
    let mut back = 0;
    while let (Some(p), Some(n)) = (text[pos..cut].chars().next_back(), text[cut..].chars().next()) {
        if back == MAX_BACK || cut - p.len_utf8() <= pos || !joins(p, n) {
            break;
        }
        cut -= p.len_utf8();
        back += 1;
    }
    if back == MAX_BACK { start } else { cut }
}

/// Cuts `text` into parts of at most `limit` UTF-16 code units, each to go as a message, in
/// order. A text that fits is one part; an empty one has none.
///
/// A part ends, within its second half, at the last blank line, else the last line break, else
/// the last end of a sentence, else the last space, and never inside a mention, a link or inline
/// code; with none of these it is cut at the limit, between whole characters. The break itself
/// goes. A code block cut in two ends the part with a closing fence and starts the next with its
/// opening line again, so both show as code.
pub fn split_long(text: &str, limit: usize, who: &Mentionable) -> Vec<String> {
    if utf16_len(text) <= limit {
        return if text.is_empty() { vec![] } else { vec![text.to_owned()] };
    }
    // Room for a code block's fences, and some text besides.
    let limit = limit.max(32);
    let fences = fences(text);
    let (kept, code) = kept_whole(text, &fences, who);
    // Whether a part may end at `at`: not in a kept range, a fence's opening line or its closing fence.
    let marks: Ranges = fences
        .iter()
        .flat_map(|f| [(f.open, f.body), (f.close, f.end)])
        .collect();
    let reach = reaching(&kept);
    let can_end = |at: usize| !inside(&reach, at) && !inside(&marks, at);
    let mut parts = Vec::new();
    let mut pos = 0;
    // The opening line of a code block the last part ended inside of.
    let mut reopen: Option<&str> = None;
    while pos < text.len() {
        // An opening line too long to repeat leaves the rest of the block as text.
        let prefix = reopen.filter(|o| utf16_len(o) + 8 <= limit / 2).unwrap_or("");
        let room = limit - utf16_len(prefix);
        if utf16_len(&text[pos..]) <= room {
            parts.push(format!("{prefix}{}", &text[pos..]));
            break;
        }
        // Leaves room for closing a code block: "\n```".
        let room = room - 1 - CLOSE.len();
        let (mut end, mut half, mut units) = (text.len(), text.len(), 0);
        for (i, ch) in text[pos..].char_indices() {
            if units >= room / 2 && half == text.len() {
                half = pos + i;
            }
            units += ch.len_utf16();
            if units > room {
                end = pos + i;
                break;
            }
        }
        // The best break of each kind, the last that may end a part: `(end of the part, start of the next)`.
        let mut best: [Option<(usize, usize)>; 4] = [None; 4];
        let mut prev = '\0';
        for (i, ch) in text[pos..end].char_indices() {
            let at = pos + i;
            if at >= half && ch.is_whitespace() && can_end(at) {
                let next = at + ch.len_utf8();
                if ch == '\n' {
                    // The part ends before the first of the two breaks, which must be a place to end too.
                    if prev == '\n' && at > half && can_end(at - 1) {
                        best[0] = Some((at - 1, next));
                    }
                    best[1] = Some((at, next));
                }
                if matches!(prev, '.' | '!' | '?' | '…') {
                    best[2] = Some((at, next));
                }
                best[3] = Some((at, next));
            }
            prev = ch;
        }
        let (mut cut, mut next) = best.into_iter().flatten().next().unwrap_or((end, end));
        if cut == end {
            // A hard cut: before what must stay whole, if that leaves something.
            let back = kept
                .iter()
                .chain(&marks)
                .copied()
                .find(|&(a, b)| a < end && end < b && a > pos)
                .map_or(end, |(a, _)| a);
            cut = whole_char_cut(text, pos, back);
            next = cut;
        }
        let fence = fences.iter().find(|f| f.body <= cut && cut <= f.close);
        // Inline code too long for a part: cut, it is closed and opened again, as a code block is.
        let in_code = code.iter().any(|&(a, b)| a < cut && cut < b);
        let mut part = String::from(prefix);
        match fence {
            None if in_code => {
                part.push_str(&text[pos..cut]);
                part.push('`');
                reopen = Some("`");
            }
            Some(f) => {
                part.push_str(&text[pos..cut]);
                if !part.ends_with('\n') {
                    part.push('\n');
                }
                part.push_str(CLOSE);
                // A part that ends right at the closing fence has closed the block for good.
                if next >= f.close {
                    next = f.end;
                    reopen = None;
                } else {
                    reopen = Some(f.opener(text));
                }
            }
            None => {
                part.push_str(text[pos..cut].trim_end());
                reopen = None;
            }
        }
        if !part.trim().is_empty() {
            parts.push(part);
        }
        if next <= pos {
            next = pos + text[pos..].chars().next().map_or(1, char::len_utf8);
        }
        pos = next;
        if reopen.is_none() {
            pos = text.len() - text[pos..].trim_start().len();
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str, limit: usize) -> Vec<String> {
        split_long(text, limit, &Mentionable::default())
    }

    /// Each `[` read the rest of its line and each space all the code blocks: texts of this length
    /// took minutes.
    #[test]
    fn a_long_line_of_brackets_or_code_blocks_is_cut_at_once() {
        let start = std::time::Instant::now();
        for text in [
            "[".repeat(400_000),
            "\u{1b}[31m\t".repeat(60_000),
            "``` ".repeat(100_000),
        ] {
            assert!(!split(&text, MESSAGE_LIMIT).is_empty());
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(20),
            "{:?}",
            start.elapsed()
        );
    }

    const GUID: &str = "aaaa0001-0000-4000-8000-000000000001";

    fn fits(parts: &[String], limit: usize) {
        for p in parts {
            assert!(utf16_len(p) <= limit, "{} > {limit}: {p:?}", utf16_len(p));
        }
    }

    #[test]
    fn a_text_that_fits_is_one_part() {
        assert_eq!(split("hello", 4096), ["hello"]);
        assert!(split("", 4096).is_empty());
        let exact = "a".repeat(4096);
        assert_eq!(split(&exact, 4096), [exact]);
    }

    #[test]
    fn parts_end_at_the_best_break_in_their_second_half() {
        // A blank line beats a line break and a sentence.
        let text = format!(
            "{}\n\n{}\n{}. {}",
            "a".repeat(30),
            "b".repeat(10),
            "c".repeat(5),
            "d".repeat(40)
        );
        let parts = split(&text, 64);
        fits(&parts, 64);
        assert_eq!(parts[0], "a".repeat(30));
        assert!(parts[1].starts_with('b'));
        // A line break in the first half is not taken: a sentence end later is.
        let text = format!("{}\n{}. {}", "a".repeat(5), "b".repeat(40), "c".repeat(40));
        let parts = split(&text, 64);
        assert_eq!(parts[0], format!("{}\n{}.", "a".repeat(5), "b".repeat(40)));
        assert_eq!(parts[1], "c".repeat(40));
    }

    #[test]
    fn words_stay_whole_and_a_long_word_is_cut() {
        let text = "word ".repeat(40);
        let parts = split(text.trim_end(), 64);
        fits(&parts, 64);
        assert!(parts.iter().all(|p| p.split(' ').all(|w| w == "word")));
        assert_eq!(parts.join(" "), text.trim_end());
        let long = "x".repeat(150);
        let parts = split(&long, 64);
        fits(&parts, 64);
        assert_eq!(parts.concat(), long);
    }

    #[test]
    fn the_limit_counts_utf16_and_keeps_emoji_whole() {
        // Each 👍🏽 is four UTF-16 units: a part of 64 holds sixteen of them.
        let text = "👍🏽".repeat(40);
        let parts = split(&text, 64);
        fits(&parts, 64);
        assert_eq!(parts.concat(), text);
        assert!(parts.iter().all(|p| p.chars().count() % 2 == 0));
    }

    /// A code block whose code starts with an empty line: the blank line right after the opening
    /// fence is no place to end a part, which would leave the fence without its block.
    #[test]
    fn a_blank_first_line_of_code_does_not_split_the_fence() {
        let text = format!("{}\n```\n\n{}\n```", "word ".repeat(600), "code\n".repeat(400));
        let parts = split(&text, 4096);
        fits(&parts, 4096);
        for p in &parts {
            assert_eq!(p.matches("```").count() % 2, 0, "{p:?}");
        }
    }

    /// Inline code spans lines; one too long for a part is closed and opened again, so what it
    /// quotes stays code: an id in it does not become a mention.
    #[test]
    fn inline_code_cut_in_two_stays_code() {
        let text = format!("{} `@{GUID}\n{}`", "x".repeat(3000), "y".repeat(2000));
        let parts = split(&text, 4096);
        fits(&parts, 4096);
        for p in &parts {
            assert_eq!(p.matches('`').count() % 2, 0, "{p:?}");
            assert!(crate::markup::mentioned_ids(p).is_empty(), "{p:?}");
        }
        let long = format!("`{}`", "code ".repeat(300));
        let parts = split(&long, 400);
        fits(&parts, 400);
        assert!(parts.len() > 3);
        assert!(
            parts.iter().all(|p| p.starts_with('`') && p.ends_with('`')),
            "{parts:?}"
        );
    }

    /// A mention by name (a person, a chat) may have spaces: it is not cut either.
    #[test]
    fn mentions_by_name_are_not_cut() {
        let who = Mentionable {
            people: &["Anna Smirnova"],
            channels: &["Design Team"],
            ids: &[],
        };
        for pad in 4060..4096 {
            let text = format!(
                "{} @Design Team and @Anna Smirnova {}",
                "x".repeat(pad),
                "z ".repeat(40)
            );
            let parts = split_long(&text, 4096, &who);
            fits(&parts, 4096);
            let all = parts.join("|");
            assert!(all.contains("@Design Team"), "{pad}: {all:?}");
            assert!(all.contains("@Anna Smirnova"), "{pad}: {all:?}");
        }
    }

    /// Flags are pairs of letters: a run of them is cut between flags, into as few parts as fit.
    #[test]
    fn flags_are_cut_between_them() {
        let text = "🇷🇺".repeat(1500);
        let parts = split(&text, 4096);
        fits(&parts, 4096);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts.concat(), text);
        assert!(parts.iter().all(|p| p.chars().count() % 2 == 0));
        // The letters pair from the start of the run, whatever they spell: every part but the last
        // holds whole pairs.
        let text = format!("🇷{}", "🇷🇺".repeat(40));
        let parts = split(&text, 64);
        fits(&parts, 64);
        assert_eq!(parts.concat(), text);
        let (_, whole) = parts.split_last().unwrap();
        assert!(whole.iter().all(|p| p.chars().count() % 2 == 0), "{parts:?}");
    }

    /// A run of accents is not one character: it is cut, not followed back to the start.
    #[test]
    fn a_run_of_accents_does_not_shrink_the_parts() {
        let text = format!("a{}", "\u{0301}".repeat(5000));
        let parts = split(&text, 4096);
        fits(&parts, 4096);
        assert!(parts.len() <= 3, "{}", parts.len());
    }

    #[test]
    fn mentions_links_and_inline_code_are_not_cut() {
        let link = "[the plan](https://example.com/plan)";
        let text = format!("{} @{GUID} {link} `a b c` {}", "a ".repeat(10), "z ".repeat(30));
        // From a limit where each of them fits in a part with the room for a closing fence.
        for limit in 48..90 {
            let parts = split(&text, limit);
            fits(&parts, limit);
            let all = parts.join(" ");
            assert!(all.contains(&format!("@{GUID}")), "{limit}: {parts:?}");
            assert!(all.contains(link), "{limit}: {parts:?}");
            assert!(all.contains("`a b c`"), "{limit}: {parts:?}");
        }
    }

    /// Two mentions in a row are both kept whole, wherever the limit falls: a cut one names no one.
    #[test]
    fn mentions_in_a_row_are_not_cut() {
        let other = GUID.replace('0', "7");
        for pad in 3980..4096 {
            let text = format!("{}(@{GUID}@{other})", "x".repeat(pad));
            let parts = split(&text, 4096);
            fits(&parts, 4096);
            let named: Vec<_> = parts.iter().flat_map(|p| crate::markup::mentioned_ids(p)).collect();
            assert_eq!(named, [GUID, other.as_str()], "{pad}: {parts:?}");
        }
    }

    /// What is found after a code block inside a link ends before the link does: the rest of the link
    /// is kept whole too.
    #[test]
    fn a_link_over_a_code_block_is_not_cut_after_it() {
        let link = "[a ```x``` `b` c d](https://e.org)";
        let text = format!("{}{link}{}", "word ".repeat(7), " z".repeat(20));
        assert_eq!(
            split(&text, 57),
            [
                "word word word word word word word".to_owned(),
                format!("{link}{}", " z".repeat(9)),
                "z z z z z z z z z z z".to_owned(),
            ]
        );
    }

    #[test]
    fn a_code_block_cut_in_two_is_closed_and_opened_again() {
        let code: Vec<String> = (0..30).map(|i| format!("line {i}")).collect();
        let text = format!("Log:\n```rust\n{}\n```\nDone", code.join("\n"));
        let parts = split(&text, 80);
        fits(&parts, 80);
        assert!(parts.len() > 2);
        for p in &parts {
            assert_eq!(p.matches("```").count() % 2, 0, "{p:?}");
        }
        assert!(parts[1].starts_with("```rust\n"));
        // Every line of the code is in some part, whole.
        let blocks: Vec<String> = parts
            .iter()
            .flat_map(|p| crate::markup::parse_blocks(p))
            .filter_map(|b| match b {
                crate::markup::Block::Code(c) => Some(c),
                crate::markup::Block::Text(_) => None,
            })
            .collect();
        let lines: Vec<&str> = blocks.iter().flat_map(|b| b.lines()).filter(|l| *l != "rust").collect();
        assert_eq!(lines, code.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(parts.last().is_some_and(|p| p.ends_with("```\nDone")));
    }

    /// Mixed texts of every kind of piece: no panic, every part fits and has something, and nothing
    /// is lost.
    #[test]
    fn any_text_is_cut_into_parts_that_fit() {
        let pieces = [
            "word",
            " ",
            "\n",
            "\n\n",
            ". ",
            "```",
            "```rust\n",
            "\n```",
            "`x y`",
            "👍🏽",
            "é",
            "🇷🇺",
            "[a b](https://e.com/x)",
            "https://e.com/a-b",
            "@aaaa0001-0000-4000-8000-000000000001",
            "**",
            "ё",
            "\u{200D}",
            "😀",
        ];
        let mut seed: u64 = 7;
        let mut next = || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize
        };
        for _ in 0..400 {
            let text: String = (0..next() % 300).map(|_| pieces[next() % pieces.len()]).collect();
            let limit = 32 + next() % 120;
            let parts = split(&text, limit);
            fits(&parts, limit);
            assert!(parts.iter().all(|p| !p.trim().is_empty()), "{parts:?}");
            // Nothing is lost: what the text shows besides spaces and fences is all in the parts, in
            // order (a code block opened again repeats its language).
            let shown = |t: &str| {
                t.chars()
                    .filter(|c| !c.is_whitespace() && *c != '`')
                    .collect::<Vec<_>>()
            };
            let mut got = shown(&parts.concat()).into_iter();
            assert!(
                shown(&text).into_iter().all(|c| got.any(|g| g == c)),
                "{text:?} {parts:?}"
            );
        }
    }

    #[test]
    fn an_unclosed_fence_is_text() {
        let text = format!("```{}", "word ".repeat(30));
        let parts = split(&text, 64);
        fits(&parts, 64);
        assert!(parts.iter().skip(1).all(|p| !p.contains("```")));
    }
}
