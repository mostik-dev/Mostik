//! Mostik's own spell checking of the message fields (#99). The backend tells which words are
//! right (`spelling.rs` there, the same dictionaries on every system) and the field underlines the
//! others with a CSS Custom Highlight, without touching its text: WebView2 checks in the language
//! of the Windows interface only, and stops checking a field focused from script. Where WebKit has
//! no highlights the field falls back on the browser's own checking (`spellcheck`).
//!
//! The dictionaries are Russian and English, and on Linux that of the system's language. On Windows
//! and macOS the words of another language are not underlined ([`Unknown`]).
//!
//! The answers are kept for the session, so a field asks only about words it has not seen. The
//! word at the caret is left alone while it is being typed, as browsers do.
//!
//! WebKit finds the place of every range of a highlight again when the text around it changes, in
//! time that grows with the text before it: with 1,600 misspelled words a key took seconds. So only
//! the words in view, and a little around it, are in the highlight ([`show_in_view`]), and a range
//! that still fits its word stays there.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range as Span;
use std::rc::Rc;

use leptos::task::spawn_local;
use mostik_core::markup::{MentionNames, Mentionable};
use mostik_core::spelling::{Script, other_language, other_latin, script, words_but_names};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Element, HtmlElement, Node, Range};

use crate::bridge;

/// The name of the highlight in the CSS (`::highlight(mostik-spelling)`).
const NAME: &str = "mostik-spelling";

/// Classes of the field's spans whose text is not prose: code, a bare address, hidden markers.
const SKIPPED: [&str; 4] = ["f-code", "f-code-block", "f-url", "mk"];

/// How long no word is asked about after a request failed, in ms.
const PAUSE_MS: f64 = 30_000.0;

/// How many words one request asks about, below the backend's limit.
const BATCH: usize = 2_000;

/// How many answers are kept: when there are more, they are dropped before a field asks again.
const KNOWN_MAX: usize = 100_000;

/// How many different words a field may have to be checked: a pasted list longer than this is
/// not prose, and asking about it would push its own answers out of [`KNOWN`].
const FIELD_MAX: usize = 20_000;

/// How many misspelled words are underlined wherever they are, without measuring which are in view.
const FEW: usize = 30;

/// A field with misspelled words.
struct Checked {
    el: HtmlElement,
    /// All of its misspelled words, in the order of the text, but the one being typed.
    wrong: Vec<Found>,
    /// Those underlined now, with their ranges.
    shown: Vec<(Range, String)>,
}

thread_local! {
    static ENABLED: Cell<bool> = const { Cell::new(true) };
    /// The field an input method is composing text in: its nodes are left alone until it is done.
    static COMPOSING: RefCell<Option<HtmlElement>> = const { RefCell::new(None) };
    /// Counts the words added to the dictionary: an answer asked for before one was added may say
    /// that word (in another case) is wrong, and is dropped.
    static LEARNED: Cell<u32> = const { Cell::new(0) };
    /// The underlined word a right button went down on: a browser may move the caret into it,
    /// taking its underline off, before its menu event comes.
    static PRESSED: RefCell<Option<(Range, String)>> = const { RefCell::new(None) };
    /// The latest right click on a word whose menu waits for its corrections, by number.
    static MENU: Cell<u32> = const { Cell::new(0) };
    static MENU_WAITING: Cell<bool> = const { Cell::new(false) };
    /// Until when (ms since the epoch) no word is asked about after the backend failed.
    static PAUSED_UNTIL: Cell<f64> = const { Cell::new(0.0) };
    /// Whether each word asked about is right.
    static KNOWN: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
    /// Words asked about whose answer has not come yet.
    static ASKED: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// The fields with misspelled words.
    static MARKED: RefCell<Vec<Checked>> = const { RefCell::new(Vec::new()) };
    static HIGHLIGHT: RefCell<Option<JsValue>> = const { RefCell::new(None) };
    /// Gives who can be mentioned now ([`set_names`]).
    static NAMES: RefCell<Option<Names>> = const { RefCell::new(None) };
    static UNKNOWN: Unknown = {
        let says = |of: fn(&web_sys::Navigator) -> Option<String>| {
            crate::settings::navigator().and_then(|n| of(&n)).unwrap_or_default()
        };
        if says(|n| n.user_agent().ok()).contains("Linux") {
            Unknown::Wrong
        } else {
            Unknown::MaybeOther { latin: other_latin(&says(web_sys::Navigator::language)) }
        }
    };
}

/// What a word no dictionary has is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unknown {
    /// Misspelled: on Linux there is the dictionary of the system's language too.
    Wrong,
    /// Maybe of a language without a dictionary, if the text tells of it ([`other_language`]); `latin`:
    /// the system is in one in Latin letters.
    MaybeOther { latin: bool },
}

impl Unknown {
    /// Which of `words`, each with whether a dictionary has it if that is known, to underline.
    fn wrong(self, words: &[(&str, Option<bool>)]) -> Vec<bool> {
        let told = || words.iter().filter_map(|(w, right)| Some((*w, (*right)?)));
        let skipped = match self {
            Unknown::Wrong => None,
            Unknown::MaybeOther { latin } => Some((
                other_language(Script::Cyrillic, false, told()),
                other_language(Script::Latin, latin, told()),
            )),
        };
        let skip = |word| match (skipped, script(word)) {
            (None, _) => false,
            (Some((cyrillic, _)), Some(Script::Cyrillic)) => cyrillic,
            (Some((_, latin)), Some(Script::Latin)) => latin,
            (Some(_), None) => true,
        };
        words
            .iter()
            .map(|(w, right)| *right == Some(false) && !skip(w))
            .collect()
    }
}

type Names = Rc<dyn Fn() -> MentionNames>;

/// `names` gives who can be mentioned: the names in mentions are not checked.
pub fn set_names(names: impl Fn() -> MentionNames + 'static) {
    NAMES.set(Some(Rc::new(names)));
}

fn get(target: &JsValue, key: &str) -> Option<JsValue> {
    js_sys::Reflect::get(target, &JsValue::from_str(key))
        .ok()
        .filter(|v| !v.is_undefined() && !v.is_null())
}

fn call(target: &JsValue, method: &str, args: &[&JsValue]) {
    let Some(f) = get(target, method).and_then(|f| f.dyn_into::<js_sys::Function>().ok()) else {
        return;
    };
    let args: js_sys::Array = args.iter().copied().collect();
    let _ = f.apply(target, &args);
}

/// The registry of highlights, `CSS.highlights`, if the browser has one.
fn registry() -> Option<JsValue> {
    get(&get(&js_sys::global(), "CSS")?, "highlights")
}

/// Whether Mostik checks spelling itself here: in the app (the backend checks) and with
/// highlights to underline with. Otherwise the browser's own checking is used.
pub fn supported() -> bool {
    bridge::available() && registry().is_some() && get(&js_sys::global(), "Highlight").is_some()
}

/// Turns the checking on or off, from the preference.
pub fn set_enabled(on: bool) {
    if ENABLED.replace(on) != on {
        refresh_all();
    }
}

/// An input method started composing text in field `el` (`Some`), or finished.
pub fn set_composing(el: Option<&HtmlElement>) {
    COMPOSING.set(el.cloned());
}

/// Whether an input method is composing text in `el` (still in the page).
fn composing(el: &HtmlElement) -> bool {
    COMPOSING.with_borrow_mut(|c| {
        // A field removed in the middle gets no `compositionend`.
        if c.as_ref().is_some_and(|f| !f.is_connected()) {
            *c = None;
        }
        c.as_ref() == Some(el)
    })
}

/// The highlight of misspelled words, made and registered on first use.
fn highlight() -> Option<JsValue> {
    HIGHLIGHT.with_borrow_mut(|slot| {
        if slot.is_none() {
            let ctor = get(&js_sys::global(), "Highlight")?
                .dyn_into::<js_sys::Function>()
                .ok()?;
            let made = js_sys::Reflect::construct(&ctor, &js_sys::Array::new()).ok()?;
            call(&registry()?, "set", &[&JsValue::from_str(NAME), &made]);
            *slot = Some(made);
        }
        slot.clone()
    })
}

/// Takes the underlines `shown` out of the highlight.
fn unmark(shown: &[(Range, String)]) {
    if shown.is_empty() {
        return;
    }
    if let Some(hl) = highlight() {
        for (range, _) in shown {
            call(&hl, "delete", &[range]);
        }
    }
}

/// Drops the fields that do not `stay`, with their underlines, and those gone from the page.
fn retain(marked: &mut Vec<Checked>, stay: impl Fn(&HtmlElement) -> bool) {
    marked.retain(|f| {
        let stays = f.el.is_connected() && stay(&f.el);
        if !stays {
            unmark(&f.shown);
        }
        stays
    });
}

/// Takes the underlines off field `el`.
pub fn clear(el: &HtmlElement) {
    MARKED.with_borrow_mut(|marked| retain(marked, |f| f != el));
}

/// Which of `n` things, one under another, reach into `top..=bottom`; `at` gives the top and the
/// bottom of one, and is asked about a few only.
fn between(n: usize, (top, bottom): (f64, f64), at: impl Fn(usize) -> (f64, f64)) -> Span<usize> {
    let first = |from: usize, past: &dyn Fn(usize) -> bool| {
        let (mut low, mut high) = (from, n);
        while low < high {
            let mid = low + (high - low) / 2;
            if past(mid) {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        low
    };
    let start = first(0, &|i| at(i).1 >= top);
    start..first(start, &|i| at(i).0 > bottom)
}

/// For each of `wanted`, the index of the same place in `had`, if it is there. Both go in the order
/// of the text.
fn kept<T: PartialEq>(had: &[T], wanted: &[T]) -> Vec<Option<usize>> {
    let mut next = 0;
    wanted
        .iter()
        .map(|w| {
            let i = next + had[next..].iter().position(|h| h == w)?;
            next = i + 1;
            Some(i)
        })
        .collect()
}

/// The misspelled words of `wrong` to underline: those in view in the field and half its height
/// around, so that a scroll finds them underlined. None in a hidden field, where every word is measured as
/// zero: the change of its size as it is shown again brings them back.
fn in_view(el: &HtmlElement, wrong: &[Found]) -> Span<usize> {
    let field = el.get_bounding_client_rect();
    if field.height() <= 0.0 {
        return 0..0;
    }
    if wrong.len() <= FEW {
        return 0..wrong.len();
    }
    let around = field.height() / 2.0;
    between(wrong.len(), (field.top() - around, field.bottom() + around), |i| {
        let rect = wrong[i].range().map(|r| r.get_bounding_client_rect());
        rect.map_or((0.0, 0.0), |r| (r.top(), r.bottom()))
    })
}

/// Underlines the misspelled words of field `el` that are in view: after a check, a scroll or a
/// change of the field's size. A range that is right already is left alone.
pub fn show_in_view(el: &HtmlElement) {
    // Its text is ahead of its words until the input method is done.
    if composing(el) {
        return;
    }
    MARKED.with_borrow_mut(|marked| {
        let Some(field) = marked.iter_mut().find(|f| f.el == *el) else {
            return;
        };
        let wanted = &field.wrong[in_view(el, &field.wrong)];
        // A range follows the edits of its text, so a word that only moved still has its own; another word
        // in its place does not.
        let had: Vec<_> = field
            .shown
            .iter()
            .map(|(r, word)| (Place::of(r), word.as_str()))
            .collect();
        let words = wanted.iter().map(|f| (Some(f.place.clone()), f.word.as_str()));
        let kept = kept(&had, &words.collect::<Vec<_>>());
        if kept.len() == had.len() && kept.iter().all(Option::is_some) {
            return;
        }
        let Some(hl) = highlight() else { return };
        let mut old: Vec<_> = std::mem::take(&mut field.shown).into_iter().map(Some).collect();
        for (f, at) in wanted.iter().zip(kept) {
            let range = match at.and_then(|i| old[i].take()) {
                Some((range, _)) => range,
                None => {
                    let Some(range) = f.range() else { continue };
                    call(&hl, "add", &[&range]);
                    range
                }
            };
            field.shown.push((range, f.word.clone()));
        }
        unmark(&old.into_iter().flatten().collect::<Vec<_>>());
    });
}

/// Where a word of a field is: its text node and its UTF-16 offsets there.
#[derive(Clone, PartialEq)]
struct Place {
    start: u32,
    end: u32,
    node: Node,
}

impl Place {
    /// Where `range` is now, if it is in one node.
    fn of(range: &Range) -> Option<Self> {
        let node = range.start_container().ok()?;
        (range.end_container().ok()? == node).then_some(())?;
        Some(Self {
            start: range.start_offset().ok()?,
            end: range.end_offset().ok()?,
            node,
        })
    }
}

/// A word of a field and its place.
struct Found {
    place: Place,
    word: String,
}

impl Found {
    fn range(&self) -> Option<Range> {
        let Place { start, end, node } = &self.place;
        let range = node.owner_document()?.create_range().ok()?;
        range.set_start(node, *start).ok()?;
        range.set_end(node, *end).ok()?;
        Some(range)
    }
}

/// The words of the field's prose, in its text nodes.
fn words_of(node: &Node, who: &Mentionable, out: &mut Vec<Found>) {
    let children = node.child_nodes();
    for i in 0..children.length() {
        let Some(n) = children.item(i) else { continue };
        match n.node_type() {
            Node::TEXT_NODE => {
                let text = n.node_value().unwrap_or_default();
                // UTF-16 offsets counted on from the last word, not from the start each time.
                let (mut byte, mut unit) = (0, 0u32);
                for r in words_but_names(&text, who) {
                    unit += text[byte..r.start].encode_utf16().count() as u32;
                    let start = unit;
                    let word = text[r.clone()].to_owned();
                    unit += word.encode_utf16().count() as u32;
                    byte = r.end;
                    let place = Place {
                        start,
                        end: unit,
                        node: n.clone(),
                    };
                    out.push(Found { place, word });
                }
            }
            Node::ELEMENT_NODE => {
                let el: &Element = n.unchecked_ref();
                if !SKIPPED.iter().any(|c| el.class_list().contains(c)) {
                    words_of(&n, who, out);
                }
            }
            _ => {}
        }
    }
}

/// The caret of field `el`, if it is focused and has nothing selected.
fn caret(el: &HtmlElement) -> Option<(Node, u32)> {
    let window = web_sys::window()?;
    if window.document()?.active_element()? != **el {
        return None;
    }
    let sel = window.get_selection().ok()??;
    sel.is_collapsed()
        .then(|| Some((sel.anchor_node()?, sel.anchor_offset())))?
}

/// Checks the field again after a change of its text or of the caret: underlines the words known
/// to be misspelled and asks about the new ones, underlining those when the answer comes.
pub fn refresh(el: &HtmlElement) {
    if composing(el) {
        return;
    }
    if !ENABLED.get() || !supported() {
        return clear(el);
    }
    let value = crate::editor::value(el);
    if !crate::editor::spellable(&value) {
        return clear(el);
    }
    let names = NAMES.with_borrow(Clone::clone).filter(|_| value.contains('@'));
    let names = names.map(|names| names()).unwrap_or_default();
    // Adjacent text nodes would cut a word in two.
    el.normalize();
    let mut found = Vec::new();
    names.with(|who| words_of(el, who, &mut found));
    if found.iter().map(|f| f.word.as_str()).collect::<HashSet<_>>().len() > FIELD_MAX {
        return clear(el);
    }
    // Not while answers are on their way: they would be dropped with the rest and asked again.
    if ASKED.with_borrow(HashSet::is_empty) {
        KNOWN.with_borrow_mut(|known| {
            if known.len() > KNOWN_MAX {
                known.clear();
            }
        });
    }
    let unknown: Vec<String> = KNOWN.with_borrow(|known| {
        ASKED.with_borrow(|asked| {
            let mut seen = HashSet::new();
            found
                .iter()
                .filter(|f| !known.contains_key(&f.word) && !asked.contains(&f.word) && seen.insert(f.word.as_str()))
                .map(|f| f.word.clone())
                .collect()
        })
    });
    if !unknown.is_empty() && js_sys::Date::now() >= PAUSED_UNTIL.get() {
        ASKED.with_borrow_mut(|asked| asked.extend(unknown.iter().cloned()));
        let learned = LEARNED.get();
        spawn_local(async move {
            for batch in unknown.chunks(BATCH) {
                let answer = bridge::check_spelling(batch.to_vec()).await;
                ASKED.with_borrow_mut(|asked| {
                    for w in batch {
                        asked.remove(w);
                    }
                });
                match answer {
                    // Asked before a word was added: these words are asked about again.
                    Ok(_) if LEARNED.get() != learned => {}
                    Ok(right) => KNOWN.with_borrow_mut(|known| known.extend(batch.iter().cloned().zip(right))),
                    // Not asked again for a while, rather than again and again while the backend fails.
                    Err(e) => {
                        leptos::logging::warn!("spelling: {e}");
                        PAUSED_UNTIL.set(js_sys::Date::now() + PAUSE_MS);
                    }
                }
            }
            // Every field: another one may have the same words and waited for this answer.
            refresh_all();
        });
    }
    let caret = caret(el);
    // The word the caret is in or at the end of is being typed.
    let typed = |p: &Place| {
        caret
            .as_ref()
            .is_some_and(|(node, at)| (p.start..=p.end).contains(at) && p.node == *node)
    };
    let wrong: Vec<Found> = KNOWN.with_borrow(|known| {
        let words: Vec<_> = found
            .iter()
            .map(|f| (f.word.as_str(), known.get(&f.word).copied()))
            .collect();
        let wrong = UNKNOWN.with(|u| u.wrong(&words));
        found
            .into_iter()
            .zip(wrong)
            .filter(|(f, wrong)| *wrong && !typed(&f.place))
            .map(|(f, _)| f)
            .collect()
    });
    if wrong.is_empty() {
        return clear(el);
    }
    MARKED.with_borrow_mut(|marked| {
        // Those of the fields gone meanwhile.
        retain(marked, |_| true);
        if let Some(field) = marked.iter_mut().find(|f| f.el == *el) {
            field.wrong = wrong;
        } else {
            marked.push(Checked {
                el: el.clone(),
                wrong,
                shown: Vec::new(),
            });
        }
    });
    show_in_view(el);
}

/// Checks every message field of the page again: after the preference changed or a word was
/// added to the dictionary.
pub fn refresh_all() {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Ok(fields) = doc.query_selector_all(".editor[contenteditable]") else {
        return;
    };
    for i in 0..fields.length() {
        if let Some(el) = fields.item(i).and_then(|n| n.dyn_into::<HtmlElement>().ok()) {
            refresh(&el);
        }
    }
}

/// The underlined word of field `el` under the point (`x`, `y` of the window), with its range.
pub fn word_at(el: &HtmlElement, x: f64, y: f64) -> Option<(Range, String)> {
    // A range follows edits of its text: the word must still be there.
    let held = PRESSED
        .take()
        .filter(|(range, word)| hits(range, x, y) && range.to_string() == word.as_str());
    held.or_else(|| {
        MARKED.with_borrow(|marked| {
            let field = marked.iter().find(|f| f.el == *el)?;
            field
                .shown
                .iter()
                .find(|(range, word)| hits(range, x, y) && range.to_string() == word.as_str())
                .map(|(range, word)| (range.clone(), word.clone()))
        })
    })
}

/// A right button went down at (`x`, `y`) of field `el`: the underlined word there is kept for
/// its menu.
pub fn press(el: &HtmlElement, x: f64, y: f64) {
    PRESSED.set(None);
    let found = word_at(el, x, y);
    PRESSED.set(found);
}

/// Whether `range` is shown under the point.
fn hits(range: &Range, x: f64, y: f64) -> bool {
    range.get_client_rects().is_some_and(|rects| {
        (0..rects.length())
            .filter_map(|i| rects.item(i))
            .any(|r| (r.left()..=r.right()).contains(&x) && (r.top()..=r.bottom()).contains(&y))
    })
}

/// "Add to dictionary": once the backend has kept the word, it and its other cases are asked about
/// again (a word added in lower case is right capitalized too).
pub fn learn(word: String) {
    spawn_local(async move {
        if let Err(e) = bridge::learn_spelling(word.clone()).await {
            return leptos::logging::warn!("spelling: {e}");
        }
        let lower = word.to_lowercase();
        LEARNED.set(LEARNED.get().wrapping_add(1));
        KNOWN.with_borrow_mut(|known| known.retain(|w, _| w.to_lowercase() != lower));
        refresh_all();
    });
}

/// A right click on a word asks for its menu: returns its number, for [`menu_ready`].
pub fn menu_asked() -> u32 {
    let n = MENU.get().wrapping_add(1);
    MENU.set(n);
    MENU_WAITING.set(true);
    n
}

/// Whether menu `n` is still wanted now that its corrections have come: no later right click, key,
/// click or leaving the field has dropped it.
pub fn menu_ready(n: u32) -> bool {
    let ready = MENU_WAITING.get() && MENU.get() == n;
    if ready {
        MENU_WAITING.set(false);
    }
    ready
}

/// Drops the menu waiting for its corrections; returns whether there was one.
pub fn menu_dropped() -> bool {
    MENU_WAITING.replace(false)
}

/// Corrections for a misspelled word, for its menu.
pub async fn suggestions(word: String) -> Vec<String> {
    bridge::spelling_suggestions(word).await.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{Unknown, between, kept};

    /// Words of a language without a dictionary are underlined only on Linux, which has that of the
    /// system's language (#149).
    #[test]
    fn another_language_is_not_misspelled() {
        let ukrainian = [
            ("Привіт", Some(false)),
            ("справи", Some(true)),
            ("буде", Some(false)),
            ("hous", Some(false)),
        ];
        let german = [
            ("Guten", Some(false)),
            ("Tag", Some(false)),
            ("превет", Some(false)),
            ("ново", None),
        ];
        let greek = [("Γειά", Some(false))];
        let other = |latin| Unknown::MaybeOther { latin };
        assert_eq!(Unknown::Wrong.wrong(&ukrainian), [true, false, true, true]);
        assert_eq!(other(false).wrong(&ukrainian), [false, false, false, true]);
        assert_eq!(other(false).wrong(&german), [true, true, true, false]);
        assert_eq!(other(true).wrong(&german), [false, false, true, false]);
        // A slip in English with the system in German.
        let english = [
            ("This", Some(true)),
            ("is", Some(true)),
            ("simple", Some(true)),
            ("tset", Some(false)),
        ];
        assert_eq!(other(true).wrong(&english), [false, false, false, true]);
        assert_eq!(Unknown::Wrong.wrong(&greek), [true]);
        assert_eq!(other(false).wrong(&greek), [false]);
    }

    /// Only the words in view are underlined, found without measuring every word: WebKit takes time
    /// for each range of a highlight at every key.
    #[test]
    fn only_words_in_view_are_found() {
        // Two words a line, lines of 20.
        let asked = std::cell::Cell::new(0);
        let at = |i: usize| {
            asked.set(asked.get() + 1);
            let top = (i / 2 * 20) as f64;
            (top, top + 20.0)
        };
        assert_eq!(between(2000, (1005.0, 1050.0), at), 100..106);
        assert!(asked.get() <= 24, "{} words measured", asked.get());
        // From above the first word to below the last one.
        assert_eq!(between(4, (-100.0, 1000.0), at), 0..4);
        assert_eq!(between(4, (100.0, 200.0), at), 4..4);
        assert_eq!(between(4, (-100.0, -50.0), at), 0..0);
        assert_eq!(between(0, (0.0, 50.0), at), 0..0);
    }

    /// The underlines that are right already stay: only the others are taken off and put on.
    #[test]
    fn underlines_that_fit_are_kept() {
        assert_eq!(kept(&[1, 3, 5], &[1, 3, 5]), [Some(0), Some(1), Some(2)]);
        // Scrolled on.
        assert_eq!(kept(&[1, 3, 5], &[3, 5, 7]), [Some(1), Some(2), None]);
        // One corrected, one new.
        assert_eq!(kept(&[1, 3, 5], &[1, 4, 5]), [Some(0), None, Some(2)]);
        assert_eq!(kept(&[1, 1], &[1, 1, 1]), [Some(0), Some(1), None]);
        assert_eq!(kept(&[], &[2]), [None]);
        assert_eq!(kept::<u32>(&[2], &[]), []);
    }
}
