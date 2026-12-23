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

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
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

/// The misspelled words underlined in a field, with their ranges.
type Marks = Vec<(Range, String)>;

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
    /// The misspelled words underlined in each field.
    static MARKED: RefCell<Vec<(HtmlElement, Marks)>> = const { RefCell::new(Vec::new()) };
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

/// Shows the ranges of every field still in the page, and forgets the fields that are gone.
fn show() {
    let Some(hl) = highlight() else { return };
    call(&hl, "clear", &[]);
    MARKED.with_borrow_mut(|marked| {
        marked.retain(|(el, _)| el.is_connected());
        for (_, ranges) in marked.iter() {
            for (range, _) in ranges {
                call(&hl, "add", &[range]);
            }
        }
    });
}

/// Takes the underlines off field `el`.
pub fn clear(el: &HtmlElement) {
    let had = MARKED.with_borrow_mut(|marked| {
        let before = marked.len();
        marked.retain(|(f, _)| f != el);
        marked.len() != before
    });
    if had {
        show();
    }
}

/// A word of a field: its text node, its UTF-16 offsets there and the word.
struct Found {
    node: Node,
    start: u32,
    end: u32,
    word: String,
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
                    let end = unit;
                    out.push(Found {
                        node: n.clone(),
                        start,
                        end,
                        word,
                    });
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

/// Whether the caret of the focused field `el` is in or at the end of `word`.
fn at_caret(el: &HtmlElement, found: &Found) -> bool {
    let window = web_sys::window();
    let focused = window
        .as_ref()
        .and_then(|w| w.document())
        .and_then(|d| d.active_element())
        .is_some_and(|a| a == **el);
    if !focused {
        return false;
    }
    let Some(sel) = window.and_then(|w| w.get_selection().ok().flatten()) else {
        return false;
    };
    sel.is_collapsed()
        && sel.anchor_node().is_some_and(|n| n == found.node)
        && (found.start..=found.end).contains(&sel.anchor_offset())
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
    let Some(doc) = el.owner_document() else { return };
    let wrong: Marks = KNOWN.with_borrow(|known| {
        let words: Vec<_> = found
            .iter()
            .map(|f| (f.word.as_str(), known.get(&f.word).copied()))
            .collect();
        let wrong = UNKNOWN.with(|u| u.wrong(&words));
        found
            .into_iter()
            .zip(wrong)
            .filter(|(f, wrong)| *wrong && !at_caret(el, f))
            .filter_map(|(f, _)| {
                let range = doc.create_range().ok()?;
                range.set_start(&f.node, f.start).ok()?;
                range.set_end(&f.node, f.end).ok()?;
                Some((range, f.word))
            })
            .collect()
    });
    MARKED.with_borrow_mut(|marked| {
        marked.retain(|(f, _)| f != el);
        if !wrong.is_empty() {
            marked.push((el.clone(), wrong));
        }
    });
    show();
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
            let (_, ranges) = marked.iter().find(|(f, _)| f == el)?;
            ranges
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
    use super::Unknown;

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
}
