//! What typing, deleting, formatting, inserting and editing links do to the text of a message
//! field: pure functions of its text, in Telemost markup, and of UTF-16 offsets into it, the units
//! the field's selection has. The DOM of the field is in [`crate::editor`], the component that
//! wires it in [`crate::compose`].

use std::ops::Range;

use mostik_core::markup::{EditSpan, Mark, edit_spans, link_address, link_at, link_markup, pasted_link, typed_address};

/// Byte index in `s` of a UTF-16 offset; a missing or out-of-range offset means the end of the text.
/// An offset inside a surrogate pair moves to the end of that character.
pub fn utf16_to_byte(s: &str, offset: Option<u32>) -> usize {
    let Some(offset) = offset else { return s.len() };
    let mut units = 0;
    for (i, ch) in s.char_indices() {
        if units >= offset as usize {
            return i;
        }
        units += ch.len_utf16();
    }
    s.len()
}

/// The length of `s` in UTF-16 units.
pub fn utf16_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// `value` with the `start..end` selection wrapped in `before`/`after`, or unwrapped when it already
/// is (the markers right around it or at its edges), as Slack's formatting buttons toggle.
/// Returns the new value and the selection over the same text.
pub(crate) fn wrap_text(
    value: &str,
    start: Option<u32>,
    end: Option<u32>,
    before: &str,
    after: &str,
) -> (String, u32, u32) {
    let start = utf16_to_byte(value, start);
    let end = utf16_to_byte(value, end).max(start);
    let selected = &value[start..end];
    let (head, tail) = (&value[..start], &value[end..]);
    // The caret at the end of formatted text: the button ends the formatting, the caret moves past the marker.
    if start == end && !after.is_empty() && tail.starts_with(after) && !head.ends_with(before) {
        let caret = utf16_len(head) + utf16_len(after);
        return (value.to_owned(), caret, caret);
    }
    let (head, selected, tail, wrap) = if head.ends_with(before) && tail.starts_with(after) {
        (
            &head[..head.len() - before.len()],
            selected,
            &tail[after.len()..],
            false,
        )
    } else if selected.len() >= before.len() + after.len() && selected.starts_with(before) && selected.ends_with(after)
    {
        (head, &selected[before.len()..selected.len() - after.len()], tail, false)
    } else {
        (head, selected, tail, true)
    };
    let (open, close) = if wrap { (before, after) } else { ("", "") };
    let from = utf16_len(head) + utf16_len(open);
    let to = from + utf16_len(selected);
    (format!("{head}{open}{selected}{close}{tail}"), from, to)
}

/// `value` with `text` in place of the `start..end` selection; `drop_before` characters before the
/// selection are removed too. Returns the new value and the caret after the inserted text.
pub(crate) fn insert_into(
    value: &str,
    start: Option<u32>,
    end: Option<u32>,
    text: &str,
    drop_before: usize,
) -> (String, u32) {
    let end = utf16_to_byte(value, end);
    let selected = utf16_to_byte(value, start).min(end);
    let start = value[..selected]
        .char_indices()
        .rev()
        .take(drop_before)
        .last()
        .map_or(selected, |(i, _)| i);
    let head = format!("{}{text}", &value[..start]);
    let caret = utf16_len(&head);
    (format!("{head}{}", &value[end..]), caret)
}

/// `value` with `text` added at its end, never in place of anything: after a space, or after a
/// line break when either has several lines; right after `value` when it is empty or ends in
/// white space. What a plugin offers goes into the field so.
pub(crate) fn append_text(value: &str, text: &str) -> String {
    let gap = if value.is_empty() || value.ends_with(char::is_whitespace) {
        ""
    } else if value.contains('\n') || text.contains('\n') {
        "\n"
    } else {
        " "
    };
    format!("{value}{gap}{text}")
}

/// `value`, which starts with a `/command` being typed, with that first word made `/name ` and the
/// rest of the text after it; returns the new value and the caret after the space.
pub(crate) fn put_command(value: &str, name: &str) -> (String, u32) {
    let lead = value.len() - value.trim_start().len();
    let rest = &value[lead..];
    let word = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let head = format!("{}/{name} ", &value[..lead]);
    let caret = utf16_len(&head);
    (format!("{head}{}", rest[word..].trim_start_matches(' ')), caret)
}

/// The marked spans of the field's text as byte offsets: where each one starts, where its text
/// starts and ends, and where it ends. Only spans with markers: a bare address is edited as text.
pub(crate) fn marked_spans(text: &str) -> Vec<[usize; 4]> {
    let mut out = Vec::new();
    let mut at = 0;
    for span in edit_spans(text) {
        match span {
            EditSpan::Plain(t) => at += t.len(),
            EditSpan::Marked { open, inner, close, .. } => {
                let inner_at = at + open.len();
                let close_at = inner_at + inner.len();
                if !(open.is_empty() && close.is_empty()) {
                    out.push([at, inner_at, close_at, close_at + close.len()]);
                }
                at = close_at + close.len();
            }
        }
    }
    out
}

/// `text` with UTF-16 offsets `start..end` deleted as the field shows them: the shown text goes,
/// the hidden markers stay, and a span whose text goes whole goes with its markers. Returns the
/// text and the caret; `None` when no marker is in or next to the range, so the browser can delete
/// it itself: it would take a hidden marker next to the range along, as the same caret position.
pub(crate) fn delete_shown(text: &str, start: u32, end: u32) -> Option<(String, u32)> {
    let from = utf16_to_byte(text, Some(start));
    let to = utf16_to_byte(text, Some(end)).max(from);
    let spans = marked_spans(text);
    let near = |a: usize, b: usize| a <= to && from <= b;
    if !spans
        .iter()
        .any(|&[open, inner, close, end]| near(open, inner) || near(close, end))
    {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut caret = 0;
    for (i, ch) in text.char_indices() {
        let gone = match spans.iter().find(|&&[open, _, _, end]| open <= i && i < end) {
            Some(&[_, inner, close, _]) if inner < close && from <= inner && close <= to => true,
            // An empty span (a code block with nothing in it) goes when the range covers it.
            Some(&[open, inner, close, end]) if inner == close && from <= open && end <= to => true,
            Some(&[_, inner, close, _]) if i < inner || i >= close => false,
            _ => from <= i && i < to,
        };
        if !gone {
            out.push(ch);
            if i < from {
                caret += ch.len_utf16() as u32;
            }
        }
    }
    Some((out, caret))
}

/// UTF-16 offset `at` of the field's text moved back or forth over the hidden markers next to it.
pub(crate) fn past_markers(text: &str, at: u32, back: bool) -> u32 {
    let spans = marked_spans(text);
    let mut at = utf16_to_byte(text, Some(at));
    while let Some(next) = spans.iter().find_map(|&[open, inner, close, end]| match back {
        true if at == inner => Some(open),
        true if at == end => Some(close),
        false if at == open => Some(inner),
        false if at == close => Some(end),
        _ => None,
    }) {
        at = next;
    }
    utf16_len(&text[..at])
}

/// `text` with `data` typed at UTF-16 offset `at`, when `at` is next to hidden markers:
/// - where a link's caption starts or ends inside its markers: the typed text goes outside the
///   link, before `[` or after `](address)`, as it does at the end of a line;
/// - outside the markers of any formatting but a code block, where the browser would put the text
///   inside: after `**` or `](address)` with text after them on the line (WebKitGTK moves a caret
///   past invisible markers to the visible text before them), before `**` or `[` at the start of a
///   line. At the end of a line the gap after the markers holds the caret, and elsewhere the
///   browser types: its typing can be undone, this cannot.
///
/// (Bold and the like go on as typed inside their markers, until their hotkey ends them.) Returns
/// the text and the caret; `None` elsewhere, where the browser types.
pub(crate) fn insert_shown(text: &str, at: u32, data: &str) -> Option<(String, u32)> {
    let byte = utf16_to_byte(text, Some(at));
    let mut from = 0;
    let mut to = None;
    for span in edit_spans(text) {
        match span {
            EditSpan::Plain(t) => from += t.len(),
            EditSpan::Marked {
                kind,
                open,
                inner,
                close,
            } => {
                let (inner_at, close_at) = (from + open.len(), from + open.len() + inner.len());
                let end = close_at + close.len();
                // A code block has lines of its own, a bare address no markers.
                let markers = kind != Mark::CodeBlock && !open.is_empty() && !close.is_empty();
                if kind == Mark::Link && byte == close_at {
                    to = Some(end);
                } else if kind == Mark::Link && byte == inner_at {
                    to = Some(from);
                } else if markers
                    && ((byte == end && text[end..].starts_with(|c: char| c != '\n'))
                        || (byte == from && (from == 0 || text[..from].ends_with('\n'))))
                {
                    to = Some(byte);
                }
                from = end;
            }
        }
    }
    let to = to?;
    let out = format!("{}{data}{}", &text[..to], &text[to..]);
    Some((out, utf16_len(&text[..to]) + utf16_len(data)))
}

/// `text` with UTF-16 offsets `start..end` replaced by `data` (pasted or put by the spell checker),
/// when the place is next to hidden markers, as [`insert_shown`]: the shown text of the range goes
/// as [`delete_shown`] takes it, the markers stay. Returns the text and the caret; `None` where the
/// browser makes the change itself.
pub(crate) fn replace_shown(text: &str, start: u32, end: u32, data: &str) -> Option<(String, u32)> {
    replace(text, start, end, data, false)
}

/// As [`replace_shown`], for `data` typed. Over the whole caption of a link the link goes too: what is
/// typed next goes outside it ([`insert_shown`]), and only the first letter would be a link.
pub(crate) fn type_shown(text: &str, start: u32, end: u32, data: &str) -> Option<(String, u32)> {
    replace(text, start, end, data, true)
}

fn replace(text: &str, start: u32, end: u32, data: &str, typed: bool) -> Option<(String, u32)> {
    let (start, end) = (start.min(end), start.max(end));
    if start == end {
        return insert_shown(text, start, data);
    }
    let (mut from, to) = (utf16_to_byte(text, Some(start)), utf16_to_byte(text, Some(end)));
    let spans = marked_spans(text);
    // Text replaced inside one caption or other formatted text stays in it: the browser puts it
    // there.
    let whole_link = |&[open, inner, close, past]: &[usize; 4], from: usize| {
        // Of the markers only a link's starts so.
        text[open..].starts_with('[') && open <= from && from <= inner && close <= to && to <= past
    };
    if spans
        .iter()
        .any(|s| s[1] <= from && to <= s[2] && !(typed && whole_link(s, from)))
    {
        return None;
    }
    // A range that starts on a span's closing marker (WebKit puts the caret before it at the end of
    // the formatted text) starts after the span: the text replaced is not in it.
    if let Some(&[_, _, _, past]) = spans
        .iter()
        .find(|&&[_, inner, close, past]| inner < close && close <= from && from < past)
    {
        from = past;
        if from >= to {
            return Some(splice(text, from, from, data));
        }
    }
    if typed && let Some(&[open, _, _, past]) = spans.iter().find(|s| whole_link(s, from)) {
        return Some(splice(text, open, past, data));
    }
    // Within one span, with its own markers at an edge of the range (the caret just before the
    // formatted word, or just after it): its visible text is replaced and the markers stay; with
    // only a marker in the range, the text goes beside the span.
    if let Some(&[open, inner, close, past]) = spans
        .iter()
        .find(|&&[open, inner, close, past]| inner < close && open <= from && to <= past)
    {
        let (a, b) = (from.max(inner), to.min(close));
        if a < b {
            return Some(splice(text, a, b, data));
        }
        let at = if from < inner { open } else { past };
        return Some(splice(text, at, at, data));
    }
    // Over the markers of other spans the replacement is the field's own: the browser would take
    // one marker of a pair and leave the other (`see [docs](url) now` with "see docs" typed over
    // became `hi](url) now`). The markers go with what they mark, or stay whole, and the text goes
    // in where the deleted text was. With no marker near, the browser does it.
    let (rest, at) = delete_shown(text, utf16_len(&text[..from]), end)?;
    Some(insert_shown(&rest, at, data).unwrap_or_else(|| {
        let byte = utf16_to_byte(&rest, Some(at));
        splice(&rest, byte, byte, data)
    }))
}

/// `text` with bytes `a..b` replaced by `data`, and the caret after it in UTF-16 units.
fn splice(text: &str, a: usize, b: usize, data: &str) -> (String, u32) {
    (
        format!("{}{data}{}", &text[..a], &text[b..]),
        utf16_len(&text[..a]) + utf16_len(data),
    )
}

/// What the link dialog edits: the link the selection is in, or the selected text to make a link of.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LinkTarget {
    /// The text of the field when the dialog opened, and the selection in it.
    pub(crate) text: String,
    pub(crate) selection: (u32, u32),
    /// Bytes of `text` the link takes the place of.
    pub(crate) range: Range<usize>,
    pub(crate) caption: String,
    pub(crate) address: String,
    /// An existing link, which the dialog can also remove.
    pub(crate) existing: bool,
}

impl LinkTarget {
    pub(crate) fn new(text: &str, start: Option<u32>, end: Option<u32>) -> Self {
        let from = utf16_to_byte(text, start);
        let to = utf16_to_byte(text, end).max(from);
        let selection = (utf16_len(&text[..from]), utf16_len(&text[..to]));
        let (range, caption, address, existing) = match link_at(text, from, to) {
            Some(link) => (
                link.range,
                text[link.caption].to_owned(),
                typed_address(&link.address),
                true,
            ),
            // A caption is one line.
            None => (from..to, text[from..to].replace('\n', " "), String::new(), false),
        };
        Self {
            text: text.to_owned(),
            selection,
            range,
            caption,
            address,
            existing,
        }
    }

    /// The text with the link saved, and the caret after it; `None` when the address is not a
    /// web or mail address or the caption cannot be one. Without a caption the address stays bare.
    pub(crate) fn save(&self, caption: &str, address: &str) -> Option<(String, u32)> {
        let address = link_address(address)?;
        if caption.trim().is_empty() {
            return Some(self.replace(&address));
        }
        Some(self.replace(&link_markup(caption, &address)?))
    }

    /// The text with the link taken off: its caption stays as plain text.
    pub(crate) fn remove(&self) -> (String, u32) {
        self.replace(&self.caption)
    }

    fn replace(&self, with: &str) -> (String, u32) {
        let head = format!("{}{with}", &self.text[..self.range.start]);
        let caret = utf16_len(&head);
        (format!("{head}{}", &self.text[self.range.end..]), caret)
    }
}

/// `text` after pasting `pasted` over the `start..end` selection, when it is a web or mail
/// address and something is selected: the link the selection is in gets the address, other
/// selected text becomes a link to it. Returns the new text and the caret after the link.
pub(crate) fn paste_link(text: &str, start: Option<u32>, end: Option<u32>, pasted: &str) -> Option<(String, u32)> {
    let address = pasted_link(pasted)?;
    let from = utf16_to_byte(text, start);
    let to = utf16_to_byte(text, end);
    if from >= to {
        return None;
    }
    let (range, caption) = match link_at(text, from, to) {
        Some(link) => (link.range, &text[link.caption]),
        None => (from..to, &text[from..to]),
    };
    let head = format!("{}{}", &text[..range.start], link_markup(caption, &address)?);
    let caret = utf16_len(&head);
    Some((format!("{head}{}", &text[range.end..]), caret))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appended_text_keeps_what_is_typed() {
        assert_eq!(append_text("", "offered"), "offered");
        assert_eq!(append_text("typed", "offered"), "typed offered");
        assert_eq!(append_text("typed ", "offered"), "typed offered");
        assert_eq!(append_text("typed\n", "offered"), "typed\noffered");
        // Several lines on either side: a line of its own.
        assert_eq!(append_text("typed", "line 1\nline 2"), "typed\nline 1\nline 2");
        assert_eq!(append_text("a\nb", "offered"), "a\nb\noffered");
    }

    #[test]
    fn a_picked_command_takes_the_first_word() {
        assert_eq!(put_command("/", "echo"), ("/echo ".to_owned(), 6));
        assert_eq!(put_command("/ec", "echo"), ("/echo ".to_owned(), 6));
        // The cursor was inside the word: all of it goes, the rest stays.
        assert_eq!(put_command("/ecxyz hello", "echo"), ("/echo hello".to_owned(), 6));
        assert_eq!(put_command("  /e", "echo"), ("  /echo ".to_owned(), 8));
        assert_eq!(put_command("/e\nnext", "echo"), ("/echo \nnext".to_owned(), 6));
    }

    #[test]
    fn formatting_toggles() {
        // Selected text between the markers, the markers selected too, and an empty pair.
        assert_eq!(
            wrap_text("a **b** c", Some(4), Some(5), "**", "**"),
            ("a b c".to_owned(), 2, 3)
        );
        assert_eq!(
            wrap_text("a **b** c", Some(2), Some(7), "**", "**"),
            ("a b c".to_owned(), 2, 3)
        );
        assert_eq!(
            wrap_text("a **** c", Some(4), Some(4), "**", "**"),
            ("a  c".to_owned(), 2, 2)
        );
        assert_eq!(
            wrap_text("a b c", Some(2), Some(3), "~~", "~~"),
            ("a ~~b~~ c".to_owned(), 4, 5)
        );
        // At the end of bold text: the caret leaves it.
        assert_eq!(
            wrap_text("a **b** c", Some(5), Some(5), "**", "**"),
            ("a **b** c".to_owned(), 7, 7)
        );
    }

    #[test]
    fn selection_offsets_are_utf16() {
        // "👍" is two UTF-16 units: "world" spans 9..14.
        let value = "👍 hello world";
        assert_eq!(
            wrap_text(value, Some(9), Some(14), "**", "**"),
            ("👍 hello **world**".to_owned(), 11, 16)
        );
        assert_eq!(
            wrap_text(value, None, None, "`", "`"),
            ("👍 hello world``".to_owned(), 15, 15)
        );
        assert_eq!(
            insert_into(value, Some(2), Some(2), "😀", 0),
            ("👍😀 hello world".to_owned(), 4)
        );
        // `:ok` typed after an emoji: the code and the colon are replaced.
        assert_eq!(
            insert_into("👍 :ok", Some(6), Some(6), "👌", 3),
            ("👍 👌".to_owned(), 5)
        );
        assert_eq!(utf16_to_byte("👍x", Some(1)), "👍".len());
    }

    #[test]
    fn deleting_keeps_markers() {
        // The first character of struck text: its markers stay.
        assert_eq!(delete_shown("a ~~bcd~~ e", 4, 5), Some(("a ~~cd~~ e".to_owned(), 4)));
        // The last one, also with the closing marker in the range.
        assert_eq!(delete_shown("a ~~bcd~~ e", 6, 7), Some(("a ~~bc~~ e".to_owned(), 6)));
        assert_eq!(delete_shown("a ~~bcd~~ e", 6, 9), Some(("a ~~bc~~ e".to_owned(), 6)));
        // Plain text next to a marker.
        assert_eq!(delete_shown("a ~~bcd~~ e", 1, 2), Some(("a~~bcd~~ e".to_owned(), 1)));
        assert_eq!(delete_shown("a ~~bcd~~ e", 9, 10), Some(("a ~~bcd~~e".to_owned(), 9)));
        // A selection from plain text into struck text.
        assert_eq!(delete_shown("a ~~bcd~~ e", 0, 5), Some(("~~cd~~ e".to_owned(), 0)));
        // All the struck text: the markers go too.
        assert_eq!(delete_shown("a ~~b~~ e", 4, 5), Some(("a  e".to_owned(), 2)));
        assert_eq!(delete_shown("a ~~bcd~~ e", 1, 10), Some(("ae".to_owned(), 1)));
        // A link keeps its address while its caption is edited.
        assert_eq!(
            delete_shown("[ab](https://x.ru)", 1, 2),
            Some(("[b](https://x.ru)".to_owned(), 1))
        );
        // Only markers in the range: nothing shown to delete.
        assert_eq!(delete_shown("a ~~b~~", 5, 7), Some(("a ~~b~~".to_owned(), 5)));
        assert_eq!(delete_shown("a ~~b~~", 7, 7), Some(("a ~~b~~".to_owned(), 7)));
        // Far from markers: the browser deletes.
        assert_eq!(delete_shown("ab ~~c~~", 0, 1), None);
        assert_eq!(delete_shown("abc", 1, 2), None);
        // UTF-16 offsets: "👍" is two units.
        assert_eq!(delete_shown("👍 **ab**", 5, 6), Some(("👍 **b**".to_owned(), 5)));
    }

    #[test]
    fn typing_at_the_edge_of_formatting_goes_outside_it() {
        // Right after a link's caption, in the middle of a line: after the link.
        assert_eq!(
            insert_shown("a [b](https://x.ru) c", 4, "x"),
            Some(("a [b](https://x.ru)x c".to_owned(), 20))
        );
        // Right before its caption: before the link.
        assert_eq!(
            insert_shown("a [b](https://x.ru) c", 3, "x"),
            Some(("a x[b](https://x.ru) c".to_owned(), 3))
        );
        // Past the link's hidden `](address)`, where the link dialog leaves the caret (#23): WebKitGTK
        // would type into the caption.
        assert_eq!(
            insert_shown("a [b](https://x.ru) c", 19, "x"),
            Some(("a [b](https://x.ru)x c".to_owned(), 20))
        );
        // Outside the markers of bold and code, with text after them or at the start of a line:
        // there, not inside.
        assert_eq!(insert_shown("a **b** c", 7, "x"), Some(("a **b**x c".to_owned(), 8)));
        assert_eq!(insert_shown("`b` c", 3, "x"), Some(("`b`x c".to_owned(), 4)));
        assert_eq!(insert_shown("**b** c", 0, "x"), Some(("x**b** c".to_owned(), 1)));
        assert_eq!(insert_shown("a\n**b**", 2, "x"), Some(("a\nx**b**".to_owned(), 3)));
        // After plain text before the markers, or at the end of a line: the browser types.
        assert_eq!(insert_shown("a **b** c", 2, "x"), None);
        assert_eq!(insert_shown("a **b**", 7, "x"), None);
        assert_eq!(insert_shown("a **b**\nc", 7, "x"), None);
        // Inside a caption, at the edges of bold inside its markers (it goes on until Ctrl+B ends
        // it), around a code block or in plain text: the browser types.
        assert_eq!(insert_shown("a [bc](https://x.ru) d", 4, "x"), None);
        assert_eq!(insert_shown("a **b** c", 5, "x"), None);
        assert_eq!(insert_shown("a **b** c", 4, "x"), None);
        assert_eq!(insert_shown("a **b** c", 1, "x"), None);
        assert_eq!(insert_shown("```\nb\n```\nc", 9, "x"), None);
    }

    /// A bare address has no markers: next to it the browser types and deletes, and the caret
    /// steps as over text.
    #[test]
    fn a_bare_address_is_edited_as_text() {
        assert_eq!(delete_shown("a https://x.ru b", 15, 16), None);
        assert_eq!(delete_shown("a https://x.ru b", 1, 2), None);
        assert_eq!(insert_shown("a https://x.ru b", 14, "x"), None);
        assert_eq!(insert_shown("a https://x.ru b", 2, "x"), None);
    }

    #[test]
    fn a_replacement_next_to_a_link_stays_outside_it() {
        // Pasted right after a link in the middle of a line: after it, not in its caption.
        assert_eq!(
            replace_shown("a [b](https://x.ru) c", 4, 4, "xy"),
            Some(("a [b](https://x.ru)xy c".to_owned(), 21))
        );
        // A word typed after a link, then replaced by the spell checker.
        assert_eq!(
            replace_shown("[b](https://x.ru)wrod c", 17, 21, "word"),
            Some(("[b](https://x.ru)word c".to_owned(), 21))
        );
        // Its range may start in the caption's end, as WebKit puts the caret there.
        assert_eq!(
            replace_shown("[b](https://x.ru)wrod c", 2, 21, "word"),
            Some(("[b](https://x.ru)word c".to_owned(), 21))
        );
        // Part of a caption or of bold text replaced: it stays inside, as the browser does it.
        assert_eq!(replace_shown("[abc](https://x.ru) tail", 1, 2, "X"), None);
        assert_eq!(replace_shown("[abc](https://x.ru) tail", 3, 4, "X"), None);
        assert_eq!(replace_shown("a **bc** d", 4, 6, "X"), None);
        // Away from markers the browser does it.
        assert_eq!(replace_shown("plain wrod here", 6, 10, "word"), None);
        // Over a marker the field does it, the pair whole or gone: "see docs" selected, "hi" typed.
        assert_eq!(
            replace_shown("see [docs](https://x.ru) now", 0, 9, "hi"),
            Some(("hi now".to_owned(), 2))
        );
        assert_eq!(replace_shown("a **bold** b", 0, 8, "hi"), Some(("hi b".to_owned(), 2)));
        // Part of the caption with the text before it: the link keeps the rest of its caption.
        assert_eq!(
            replace_shown("see [docs](https://x.ru) now", 0, 7, "hi"),
            Some(("hi[cs](https://x.ru) now".to_owned(), 2))
        );
        // A range with a span's own marker at its edge (the caret just before or after the
        // formatted word): its visible text is replaced, the markers stay.
        let link = "see [docs](https://x.ru) now";
        assert_eq!(
            replace_shown(link, 4, 7, "hi"),
            Some(("see [hics](https://x.ru) now".to_owned(), 7))
        );
        assert_eq!(
            replace_shown(link, 7, 24, "X"),
            Some(("see [doX](https://x.ru) now".to_owned(), 8))
        );
        assert_eq!(
            replace_shown(link, 24, 7, "X"),
            Some(("see [doX](https://x.ru) now".to_owned(), 8))
        );
        assert_eq!(
            replace_shown(link, 4, 9, "X"),
            Some(("see [X](https://x.ru) now".to_owned(), 6))
        );
        assert_eq!(
            replace_shown("a **bold** b", 2, 6, "X"),
            Some(("a **Xld** b".to_owned(), 5))
        );
        assert_eq!(
            replace_shown("[first](https://a.ru)[second](https://b.ru)", 21, 25, "X"),
            Some(("[first](https://a.ru)[Xond](https://b.ru)".to_owned(), 23))
        );
        // A word right after bold text, its range from the bold's closing marker: outside it.
        assert_eq!(
            replace_shown("**b**wrod c", 3, 9, "word"),
            Some(("**b**word c".to_owned(), 9))
        );
        assert_eq!(
            replace_shown("a **bold**", 8, 10, "x"),
            Some(("a **bold**x".to_owned(), 11))
        );
        // An empty code block covered by the range goes with it.
        assert_eq!(replace_shown("a `````` b", 0, 10, "hi"), Some(("hi".to_owned(), 2)));
        // Plain text that would read as a link once part of it is gone: the browser does it.
        assert_eq!(replace_shown("[docs\nold](https://x.ru)", 5, 9, "\nnew"), None);
        // From inside bold text past its end: the bold keeps what is left of it, and the text
        // typed goes on from there, as it was started inside.
        assert_eq!(
            replace_shown("a **bold** b", 6, 11, "X"),
            Some(("a **boX**b".to_owned(), 7))
        );
        assert_eq!(replace_shown("a [bc](https://x.ru) d", 4, 4, "x"), None);
        assert_eq!(past_markers("a https://x.ru", 2, false), 2);
        assert_eq!(past_markers("a https://x.ru", 14, true), 14);
    }

    #[test]
    fn typing_over_a_whole_caption_takes_the_link_away() {
        let link = "see [docs](https://x.ru) now";
        // Also with a hidden marker at an edge of the selection.
        for (start, end) in [(5, 9), (9, 5), (5, 24), (4, 9), (4, 24)] {
            assert_eq!(
                type_shown(link, start, end, "h"),
                Some(("see h now".to_owned(), 5)),
                "{start}..{end}"
            );
        }
        // From before the hidden marker of the bold text next to it.
        assert_eq!(
            type_shown("**b**[docs](https://x.ru)", 3, 10, "h"),
            Some(("**b**h".to_owned(), 6))
        );
        // With an address after it that would be the link's own then.
        assert_eq!(
            type_shown("[a[docs](https://x.ru)](https://y.ru)", 3, 7, "x"),
            Some(("[ax](https://y.ru)".to_owned(), 3))
        );
        // Part of the caption, bold text and the caret: as any replacement.
        assert_eq!(type_shown(link, 7, 9, "h"), None);
        assert_eq!(type_shown(link, 5, 7, "h"), None);
        assert_eq!(type_shown("a **bc** d", 4, 6, "h"), None);
        assert_eq!(type_shown(link, 9, 9, "h"), replace_shown(link, 9, 9, "h"));
        // The spell checker's word for the caption is a caption too.
        assert_eq!(replace_shown(link, 5, 9, "dogs"), None);
    }

    #[test]
    fn caret_steps_over_markers() {
        assert_eq!(past_markers("a ~~b~~", 7, true), 5);
        assert_eq!(past_markers("a ~~b~~", 4, true), 2);
        assert_eq!(past_markers("a ~~b~~", 2, false), 4);
        assert_eq!(past_markers("~~a~~**b**", 5, true), 3);
        assert_eq!(past_markers("~~a~~**b**", 3, false), 7);
        assert_eq!(past_markers("a ~~b~~", 1, true), 1);
    }

    #[test]
    fn link_dialog_makes_and_edits_links() {
        // "docs" selected (UTF-16 offsets: "👍" is two units).
        let new = LinkTarget::new("👍 see docs now", Some(7), Some(11));
        assert_eq!((new.caption.as_str(), new.existing), ("docs", false));
        assert_eq!(
            new.save("docs", "e.org/a(1)"),
            Some(("👍 see [docs](https://e.org/a%281%29) now".to_owned(), 37))
        );
        assert_eq!(new.save("docs", ""), None);
        assert_eq!(new.save("a [b", "e.org"), None);
        assert_eq!(
            new.save(" ", "e.org"),
            Some(("👍 see https://e.org now".to_owned(), 20))
        );

        // The caret inside a link: the dialog edits that link.
        let text = "see [docs](https://e.org/a%28b%29) now";
        let old = LinkTarget::new(text, Some(6), Some(6));
        assert_eq!(
            (old.caption.as_str(), old.address.as_str(), old.existing),
            ("docs", "https://e.org/a(b)", true)
        );
        assert_eq!(
            old.save("the docs", "https://e.org/x"),
            Some(("see [the docs](https://e.org/x) now".to_owned(), 31))
        );
        assert_eq!(old.remove(), ("see docs now".to_owned(), 8));

        // Nothing selected: the link goes in at the caret.
        let empty = LinkTarget::new("ab", Some(1), Some(1));
        assert_eq!(empty.caption, "");
        assert_eq!(
            empty.save("x", "https://e.org"),
            Some(("a[x](https://e.org)b".to_owned(), 19))
        );
    }

    #[test]
    fn pasting_an_address_over_a_selection_links_it() {
        assert_eq!(
            paste_link("see docs now", Some(4), Some(8), "https://e.org/(x)\n"),
            Some(("see [docs](https://e.org/%28x%29) now".to_owned(), 33))
        );
        // Inside a link: its address changes.
        assert_eq!(
            paste_link("[docs](https://e.org) now", Some(1), Some(3), "mailto:olga@example.com"),
            Some(("[docs](mailto:olga@example.com) now".to_owned(), 31))
        );
        // Nothing selected, not an address, or a selection that cannot be a caption: an ordinary paste.
        assert_eq!(paste_link("see docs", Some(4), Some(4), "https://e.org"), None);
        assert_eq!(paste_link("see docs", Some(4), Some(8), "plain words"), None);
        assert_eq!(paste_link("a\nb", Some(0), Some(3), "https://e.org"), None);
    }
}
