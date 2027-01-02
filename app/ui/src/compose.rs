//! What the three message fields share (the chat composer, the thread reply and the in-place
//! editor of a message), as in Slack: the formatting toolbar and its hotkeys, the "Add link"
//! dialog, a link pasted over selected text, and files pasted or dropped into a message.

use leptos::ev;
use leptos::html;
use leptos::portal::Portal;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::{ChatId, Timestamp};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::Closure;

use crate::app::drafts::{Draft, DraftKey};
use crate::app::{Ctx, on_resize, place_caret, scoped_window_listener, selection, wrap_selection};
use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::keys::{self, Action};
use crate::modal::Modal;
use crate::text_edit::{LinkTarget, insert_into, paste_link, utf16_len};
use crate::undo::{self, History, Kind};
use crate::{bridge, editor};

/// A message field as its toolbar, hotkeys and dialogs see it.
#[derive(Clone, Copy)]
pub struct Field {
    area: NodeRef<html::Div>,
    /// Takes the text of the field after a change made here.
    changed: Callback<String>,
    /// What the open "Add link" dialog edits.
    link: RwSignal<Option<LinkTarget>>,
    /// Ctrl+Z and its redo (see [`undo`]).
    history: StoredValue<History>,
    /// The field before the change an `input` event is about to report, and what it is.
    pending: StoredValue<Option<(undo::State, Kind)>>,
}

/// The text of field `el` and where its caret is.
fn state_of(el: &web_sys::HtmlElement) -> undo::State {
    state(editor::value(el), selection(el))
}

fn state(text: String, selected: editor::Selected) -> undo::State {
    let caret = selected.1.unwrap_or_else(|| utf16_len(&text));
    undo::State { text, caret }
}

impl Field {
    pub fn new(area: NodeRef<html::Div>, changed: impl Fn(String) + Send + Sync + 'static) -> Self {
        Self {
            area,
            changed: Callback::new(changed),
            link: RwSignal::new(None),
            history: StoredValue::new(History::default()),
            pending: StoredValue::new(None),
        }
    }

    /// The field now shows text put in from outside (the draft of another chat, nothing after a
    /// sending): Ctrl+Z does not go back into what was there.
    pub fn reset_history(self) {
        self.history.update_value(History::reset);
    }

    /// Records the change of field `el` from `before` to what it shows now.
    fn note(self, el: &web_sys::HtmlElement, before: undo::State, kind: Kind) {
        self.record(before, &state_of(el), kind);
    }

    fn record(self, before: undo::State, after: &undo::State, kind: Kind) {
        self.history
            .update_value(|h| h.record(before, after, kind, js_sys::Date::now()));
    }

    /// Ctrl+Z (`back`) or its redo: the field as it was before the last step, or after the step
    /// undone last.
    fn travel(self, back: bool) {
        let Some(el) = self.area.get_untracked() else {
            return;
        };
        // The `input` it sends is no change of the user's.
        self.pending.set_value(None);
        let current = state_of(&el);
        let to = self
            .history
            .try_update_value(|h| if back { h.undo(current) } else { h.redo(current) })
            .flatten();
        if let Some(to) = to {
            place_caret(&el, &to.text, to.caret);
            // As if typed: the field's owner saves the draft and looks for suggestions again.
            let init = web_sys::EventInit::new();
            init.set_bubbles(true);
            if let Ok(input) = web_sys::Event::new_with_event_init_dict("input", &init) {
                let _ = el.dispatch_event(&input);
            }
        }
    }

    /// Makes a change of the field's for the user (a line break, a picked suggestion) with `make`,
    /// which returns the new text, as one step of the undo history.
    pub fn edit(self, make: impl FnOnce(&web_sys::HtmlElement) -> String) -> Option<String> {
        let el = self.area.get_untracked()?;
        let was = state_of(&el);
        let text = make(&el);
        self.note(&el, was, Kind::Other);
        Some(text)
    }

    /// Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y (⌘ on macOS, where ⇧⌘Z is the redo). Returns whether the
    /// key was one of them. By the letter (see [`undo_letter`]).
    fn undo_key(self, e: &ev::KeyboardEvent) -> bool {
        let Some(back) = undo_shortcut(e) else { return false };
        e.prevent_default();
        self.travel(back);
        true
    }

    /// Wraps the selection in markup markers or takes them off, as the toolbar buttons do.
    pub fn wrap(self, before: &str, after: &str) {
        if let Some(el) = self.area.get_untracked() {
            let was = state_of(&el);
            let text = wrap_selection(&el, before, after);
            self.note(&el, was, Kind::Other);
            self.changed.run(text);
        }
    }

    /// Puts `text` in place of the `start..end` selection kept from before a picker took the focus.
    fn insert_at(self, text: &str, (start, end): (Option<u32>, Option<u32>)) {
        if let Some(el) = self.area.get_untracked() {
            let was = state_of(&el);
            let (value, caret) = insert_into(&editor::value(&el), start, end, text, 0);
            place_caret(&el, &value, caret);
            self.note(&el, was, Kind::Other);
            self.changed.run(value);
        }
    }

    /// The text of the field, if it is still in the page.
    pub fn text(self) -> Option<String> {
        self.area.try_get_untracked().flatten().map(|el| editor::value(&el))
    }

    /// Puts `with` in place of text offsets `at` of a misspelled word, if the field still has
    /// the text `was` it had when the word's menu opened.
    pub fn replace_word(self, was: &str, at: (u32, u32), with: &str) {
        if self.text().as_deref() == Some(was) {
            self.insert_at(with, (Some(at.0), Some(at.1)));
        }
    }

    /// Opens the "Add link" dialog for the link the caret is in, or for the selected text.
    pub fn open_link(self) {
        if let Some(el) = self.area.get_untracked() {
            let (start, end) = selection(&el);
            self.link.set(Some(LinkTarget::new(&editor::value(&el), start, end)));
        }
    }

    /// Closes the link dialog with the text it made, or with nothing to put the selection back.
    fn close_link(self, made: Option<(String, u32)>) {
        let Some(target) = self.link.get_untracked() else {
            return;
        };
        self.link.set(None);
        let Some(el) = self.area.get_untracked() else { return };
        match made {
            // The field cannot change under the dialog; if it did, the link is not put over it.
            Some((text, caret)) if editor::value(&el) == target.text => {
                let was = state_of(&el);
                place_caret(&el, &text, caret);
                self.note(&el, was, Kind::Other);
                self.changed.run(text);
            }
            _ => {
                let _ = el.focus();
                editor::set_selection(&el, target.selection.0, target.selection.1);
            }
        }
    }

    /// Formatting hotkeys, as in Slack: Ctrl+B bold, Ctrl+I italic, Ctrl+Shift+X strikethrough,
    /// Ctrl+Shift+U or Ctrl+Shift+K a link; Cmd in place of Ctrl on macOS, where Ctrl+B and Ctrl+I
    /// stay the field's. Or the keys the user gave them (see [`keys`]). Returns whether the key was
    /// one of them.
    pub fn hotkey(self, e: &ev::KeyboardEvent) -> bool {
        if keys::pressed(e, Action::Bold) {
            self.wrap("**", "**");
        } else if keys::pressed(e, Action::Italic) {
            self.wrap("__", "__");
        } else if keys::pressed(e, Action::Strike) {
            self.wrap("~~", "~~");
        } else if keys::pressed(e, Action::Link) {
            self.open_link();
        } else {
            return false;
        }
        e.prevent_default();
        true
    }

    /// Ctrl+V of a web or mail address over selected text, as in Slack: the text becomes a link
    /// to it, or the link the selection is in gets the new address. Returns whether it did.
    pub fn paste_link(self, e: &ev::ClipboardEvent) -> bool {
        let Some(el) = self.area.get_untracked() else {
            return false;
        };
        let Some(pasted) = e.clipboard_data().and_then(|d| d.get_data("text/plain").ok()) else {
            return false;
        };
        let (start, end) = selection(&el);
        let Some((text, caret)) = paste_link(&editor::value(&el), start, end, &pasted) else {
            return false;
        };
        e.prevent_default();
        let was = state_of(&el);
        place_caret(&el, &text, caret);
        self.note(&el, was, Kind::Other);
        self.changed.run(text);
        true
    }
}

/// The selection a field was left with, as text offsets, and the text it had.
type Left = (u32, u32, String);

/// What to select in a field with `text` that has the focus by Tab or from code, as when a dialog closes:
/// what it was `left` with, or the end of a text put in meanwhile (another chat's draft). `now` is its
/// selection, if it has one: at the start (0, or `first`, see [`editor::first_offset`]) the browser may have
/// put it there, elsewhere it stays.
fn put_back(now: (Option<u32>, Option<u32>), first: u32, left: Option<&Left>, text: &str) -> Option<(u32, u32)> {
    let elsewhere = match now {
        (Some(start), Some(end)) => start != end || start != 0 && start != first,
        _ => false,
    };
    if text.is_empty() || elsewhere {
        return None;
    }
    let end = utf16_len(text);
    let to = left
        .filter(|(.., was)| was == text)
        .map_or((end, end), |&(start, end, _)| (start, end));
    (now != (Some(to.0), Some(to.1))).then_some(to)
}

/// Where the caret of a field was when the focus left it.
#[derive(Clone, Copy)]
struct Caret {
    area: NodeRef<html::Div>,
    /// What was selected last while the field had the focus: by the time of `blur` WebKit has taken the
    /// selection out of it.
    last: StoredValue<Option<web_sys::Range>, LocalStorage>,
    left: StoredValue<Option<Left>>,
}

impl Caret {
    fn new(area: NodeRef<html::Div>) -> Self {
        let last = StoredValue::new_local(None);
        let note = Closure::<dyn Fn()>::new(move || {
            let el = area.try_get_untracked().flatten();
            // Without the focus the selection may stay in the field, and moves as it is filled anew.
            let focused = el.is_some_and(|el| document().active_element().is_some_and(|a| a == **el));
            let selection = window().get_selection().ok().flatten().filter(|_| focused);
            if let Some(range) = selection.and_then(|s| s.get_range_at(0).ok()) {
                last.try_set_value(Some(range.clone_range()));
            }
        });
        // It does not bubble to the window, but is caught on its way down.
        let event = "selectionchange";
        let on = window().add_event_listener_with_callback_and_bool(event, note.as_ref().unchecked_ref(), true);
        debug_assert!(on.is_ok());
        let note = leptos::__reexports::send_wrapper::SendWrapper::new(note);
        on_cleanup(move || {
            let note = note.take();
            let note = note.as_ref().unchecked_ref();
            let _ = window().remove_event_listener_with_callback_and_bool(event, note, true);
        });
        Self {
            area,
            last,
            left: StoredValue::new(None),
        }
    }

    /// The focus leaves the field.
    fn leave(self) {
        let Some(el) = self.area.try_get_untracked().flatten() else {
            return;
        };
        let last = self.last.try_get_value().flatten();
        let at = match selection(&el) {
            (Some(start), Some(end)) => Some((start, end)),
            _ => last.and_then(|range| editor::offsets(&el, &range)),
        };
        self.left
            .try_set_value(at.map(|(start, end)| (start, end, editor::value(&el))));
    }

    /// The focus is back in the field, not by a press, which puts the caret itself.
    fn back(self) {
        let Some(el) = self.area.try_get_untracked().flatten() else {
            return;
        };
        let to = self.left.try_with_value(|left| {
            put_back(
                selection(&el),
                editor::first_offset(&el),
                left.as_ref(),
                &editor::value(&el),
            )
        });
        if let Some((start, end)) = to.flatten() {
            editor::set_selection(&el, start, end);
        }
    }
}

/// The `contenteditable` of a message field, one for the composer of a chat or thread and for the
/// in-place editor of a message: it shows its text formatted with the markers hidden (see
/// [`editor`]) and makes the changes next to the markers itself. A key goes to the input method
/// first, then to the formatting hotkeys, then to `on_key` (suggestions, Enter, Esc). A paste goes
/// to `on_paste` first (files), then makes a link of selected text, else the browser pastes.
#[component]
pub fn FieldArea(
    field: Field,
    /// The text after the user typed, deleted or pasted.
    #[prop(into)]
    on_input: Callback<String>,
    #[prop(into)] on_key: Callback<ev::KeyboardEvent>,
    /// Takes a paste before the field does; returns whether it took it.
    #[prop(optional, into)]
    on_paste: Option<Callback<ev::ClipboardEvent, bool>>,
    #[prop(optional, into)] on_blur: Option<Callback<()>>,
    #[prop(optional, into)] placeholder: MaybeProp<String>,
    /// While true, no line break goes in, wherever the focus is: WebKit edits the field where its
    /// caret stayed even with the focus on the page or in a dialog.
    #[prop(optional, into)]
    no_breaks: MaybeProp<bool>,
) -> impl IntoView {
    let c = expect_context::<Ctx>();
    let area = field.area;
    // A line too long to check in time turns the spell checking off until it is gone (#18). Set
    // on the element at once too: the attribute follows the signal only after the event.
    let spellable = RwSignal::new(true);
    let set_spellable = move |el: &web_sys::HtmlElement, on: bool| {
        if on != spellable.get_untracked() {
            spellable.set(on);
        }
        if !on {
            let _ = el.set_attribute("spellcheck", "false");
        }
    };
    // Mostik underlines misspelled words itself where it can (#99); the browser's own checking is
    // the fallback.
    let own = crate::spelling::supported();
    Effect::new(move |_| {
        let on = c.settings.with(|s| s.spell_check);
        if let Some(el) = area.get() {
            crate::spelling::set_enabled(on);
            crate::spelling::refresh(&el);
        }
    });
    let caret = Caret::new(area);
    // A press is going on in the field: it puts the caret where it is.
    let pressed = StoredValue::new(false);
    // The key that closed the menu of a misspelled word, held down: its repeats go no further.
    let swallowed: StoredValue<Option<String>> = StoredValue::new(None);
    // The field may be gone already: `blur` comes after its component is disposed (#61).
    let recheck = move || {
        if let Some(el) = area.try_get_untracked().flatten() {
            crate::spelling::refresh(&el);
        }
    };
    // Only the words in view are underlined.
    let show_underlines = move || {
        if let Some(el) = area.try_get_untracked().flatten() {
            crate::spelling::show_in_view(&el);
        }
    };
    if own {
        on_resize(area, area, show_underlines);
    }
    // A right click on an underlined word: its corrections instead of the browser's menu, opened
    // once they are known, so the menu is measured with them. The word is selected, as a browser
    // does, which also gives its offsets in the text.
    let word_menu = move |e: ev::MouseEvent| {
        let Some(el) = area.try_get_untracked().flatten() else {
            return;
        };
        let (x, y) = (f64::from(e.client_x()), f64::from(e.client_y()));
        let Some((range, word)) = crate::spelling::word_at(&el, x, y) else {
            crate::spelling::menu_dropped();
            return;
        };
        e.prevent_default();
        e.stop_propagation();
        if let Some(sel) = window().get_selection().ok().flatten() {
            let _ = sel.remove_all_ranges();
            let _ = sel.add_range(&range);
        }
        let (Some(start), Some(end)) = selection(&el) else {
            return;
        };
        let was = editor::value(&el);
        let asked = crate::spelling::menu_asked();
        spawn_local(async move {
            let fixes = crate::spelling::suggestions(word.clone()).await;
            // Not over another menu opened meanwhile ("Send later" keeps the focus here).
            let free = c.ctx_menu.with_untracked(Option::is_none);
            if crate::spelling::menu_ready(asked) && free && field.text().as_deref() == Some(was.as_str()) {
                crate::app::open_spelling_menu(c, (x, y), field, word, was, (start, end), fixes);
            }
        });
    };
    view! {
        <div class="editor" node_ref=area contenteditable="plaintext-only" role="textbox" aria-multiline="true"
            spellcheck=move || if !own && c.settings.with(|s| s.spell_check) && spellable.get() { "true" } else { "false" }
            aria-placeholder=move || placeholder.get()
            on:input=move |_| {
                if let Some(el) = area.get_untracked() {
                    let text = editor::tidy(&el, &crate::custom::lookup(c));
                    set_spellable(&el, editor::spellable(&text));
                    if let Some((before, kind)) = field.pending.try_update_value(Option::take).flatten() {
                        field.record(before, &state(text.clone(), selection(&el)), kind);
                    }
                    on_input.run(text);
                    crate::spelling::refresh(&el);
                }
            }
            on:beforeinput=move |e: ev::InputEvent| {
                if no_breaks.get_untracked().unwrap_or(false) && editor::breaks_line(&e) {
                    return e.prevent_default();
                }
                if let Some(el) = area.get_untracked() {
                    // "Undo" in the context menu, and Ctrl+Z where the browser takes it first.
                    let kind = e.input_type();
                    if kind == "historyUndo" || kind == "historyRedo" {
                        e.prevent_default();
                        return field.travel(kind == "historyUndo");
                    }
                    // Typing over a selection replaces it: a step of its own.
                    let (text, selected) = (editor::value(&el), selection(&el));
                    let kind = if selected.0 != selected.1 {
                        Kind::Other
                    } else if kind.starts_with("insertText") || kind == "insertCompositionText" {
                        Kind::Typing
                    } else if kind.starts_with("delete") {
                        Kind::Deleting
                    } else {
                        Kind::Other
                    };
                    field.pending.set_value(Some((state(text.clone(), selected), kind)));
                    // Before the browser puts the text in and checks the line it went into.
                    if spellable.get_untracked() && !editor::spellable_after(&text, &e) {
                        set_spellable(&el, false);
                    }
                    editor::before_input(&el, &e, (&text, selected), &crate::custom::lookup(c));
                    // Made here, its `input` has come already; or nothing changed, only the caret
                    // moved. Either way no `input` is to come for it.
                    if e.default_prevented() {
                        field.pending.set_value(None);
                    }
                }
            }
            // The window's shortcuts are not the field's: given keys like Ctrl+↑, zoom would also
            // edit the last message.
            on:keydown=move |e: ev::KeyboardEvent| {
                // A key closes the menu of a misspelled word, open or waiting for its corrections; Esc
                // and Enter go no further, nor do their repeats, as they would cancel an edit or send
                // the message. A modifier alone leaves the menu: Ctrl may start Ctrl+Enter.
                let key = e.key();
                let modifier = matches!(key.as_str(), "Control" | "Shift" | "Alt" | "AltGraph" | "Meta" | "CapsLock");
                let closed = !modifier && (crate::spelling::menu_dropped() | crate::app::close_spelling_menu(c));
                let stop = matches!(key.as_str(), "Escape" | "Enter");
                if closed && stop {
                    swallowed.set_value(Some(key.clone()));
                }
                let repeat = e.repeat() && swallowed.with_value(|k| k.as_deref() == Some(key.as_str()));
                if closed && stop || repeat {
                    e.prevent_default();
                    e.stop_propagation();
                    return;
                }
                if !e.is_composing() && !field.undo_key(&e) && !field.hotkey(&e) && !keys::window_shortcut(&e) {
                    on_key.run(e);
                }
            }
            on:paste=move |e: ev::ClipboardEvent| {
                if !on_paste.is_some_and(|take| take.run(e.clone())) {
                    field.paste_link(&e);
                }
            }
            // What is dropped goes where it is dropped: the browser puts the caret there, then the focus here, all
            // of it before the timer. A drop of files gives no focus.
            on:drop=move |_| {
                pressed.set_value(true);
                set_timeout(move || _ = pressed.try_set_value(false), std::time::Duration::ZERO);
            }
            on:focus=move |_| {
                if !pressed.try_get_value().unwrap_or(true) {
                    caret.back();
                }
            }
            // A field removed with the focus in it (the chat switched to "Files" or "Pinned") gets
            // `blur` after its component, `on_blur` with it, is disposed (#61).
            on:blur=move |_| {
                pressed.try_set_value(false);
                caret.leave();
                crate::spelling::menu_dropped();
                recheck();
                if let Some(blur) = on_blur {
                    blur.try_run(());
                }
            }
            on:compositionstart=move |_| crate::spelling::set_composing(area.try_get_untracked().flatten().as_deref())
            on:compositionend=move |_| { crate::spelling::set_composing(None); crate::spelling::refresh_all(); }
            // The caret left the word it was typing.
            on:keyup=move |e: ev::KeyboardEvent| {
                if swallowed.with_value(|k| k.as_deref() == Some(e.key().as_str())) {
                    swallowed.set_value(None);
                }
                recheck();
            }
            // A right button keeps the word under it for its menu; another drops a menu waiting
            // for its corrections.
            on:mousedown=move |e: ev::MouseEvent| {
                pressed.set_value(true);
                if e.button() == 2 {
                    if let Some(el) = area.try_get_untracked().flatten() {
                        crate::spelling::press(&el, f64::from(e.client_x()), f64::from(e.client_y()));
                    }
                } else {
                    crate::spelling::menu_dropped();
                }
            }
            // Not a right button's: a browser may put the caret in the word just before its menu.
            on:mouseup=move |e: ev::MouseEvent| {
                pressed.set_value(false);
                if e.button() == 0 {
                    recheck();
                }
            }
            on:contextmenu=word_menu
            on:scroll=move |_| show_underlines()
        ></div>
    }
}

/// Where the emoji picker of a field opens, and the field's selection it inserts into: the
/// picker's search takes the focus.
type PickerAt = ((f64, f64), (Option<u32>, Option<u32>));

/// An emoji button for a message field: opens the picker and inserts the emoji where the caret or
/// selection was when it opened, then gives the focus back to the field.
#[component]
pub fn EmojiButton(
    field: Field,
    class: &'static str,
    size: u32,
    #[prop(optional)] stickers: Option<Memo<Option<DraftKey>>>,
) -> impl IntoView {
    let picker: RwSignal<Option<PickerAt>> = RwSignal::new(None);
    let open_picker = move |e: ev::MouseEvent| {
        if let Some(el) = field.area.get_untracked() {
            picker.set(Some((crate::emoji::anchor_of(&e), selection(&el))));
        }
    };
    view! {
        // The press keeps the focus and selection in the field.
        <button class=class title=tr().emoji_btn on:mousedown=|e: ev::MouseEvent| e.prevent_default() on:click=open_picker>
            <Icon icon=I::Smile size=size/>
        </button>
        {move || picker.get().map(|(at, sel)| {
            let c = expect_context::<Ctx>();
            // Read once: the picker would be built again, losing what is typed in its search, at
            // every change of the snapshot or the emoji sets.
            let custom = untrack(|| crate::custom::for_chat(c, &c.current.get_untracked()));
            let close = Callback::new(move |_| {
                picker.set(None);
                // Not into a field under a dialog (closed by a resize with Preferences open): Enter would send.
                if let Some(el) = field.area.get_untracked()
                    && !crate::modal::covers(&el)
                {
                    let _ = el.focus();
                    if let (Some(a), Some(b)) = sel {
                        editor::set_selection(&el, a, b);
                    }
                }
            });
            let expected = stickers.and_then(|to| to.get_untracked());
            let original = expected.clone();
            let chat = c.current.get_untracked();
            let thread = c.thread.get_untracked();
            // A pane opened or closed, as a profile that covers the chat in a narrow window, closes it too.
            let panes = c.panes.get_untracked();
            Effect::new(move |_| {
                if c.current.get() != chat
                    || c.thread.get() != thread
                    || c.panes.with(|p| *p != panes)
                    || stickers.and_then(|to| to.get()) != original
                {
                    picker.set(None);
                }
            });
            // Followed while open: a failed text may come back into the field as important.
            let blocked = {
                let key = expected.clone();
                // A memo: other drafts changing do not build the picker again.
                Memo::new(move |_| {
                    key.as_ref().is_some_and(|key| c.drafts.with(|all| all.get(key).is_some_and(Draft::blocks_stickers)))
                })
            };
            let on_sticker = expected.map(|key| Callback::new(move |item| {
                if picker.with_untracked(Option::is_some)
                    && stickers.and_then(|to| to.get_untracked()).as_ref() == Some(&key)
                    && crate::ops::send_sticker(c, &key, item)
                {
                    close.run(());
                }
            }));
            view! {
                <crate::emoji::EmojiPicker source=crate::emoji::Source::Text anchor=(at.0 + 324.0, at.1)
                    custom=custom can_add=c.live
                    on_close=close on_sticker blocked
                    on_pick=Callback::new(move |glyph: String| {
                        picker.set(None);
                        field.insert_at(&glyph, sel);
                    })/>
            }
        })}
    }
}

/// Formatting buttons of a message field: each wraps the selection in Telemost markup markers or
/// takes them off, "Link" opens the "Add link" dialog. A press keeps the focus and selection in the
/// field. `emoji` adds an emoji button, for a field without one of its own.
#[component]
pub fn FormatBar(field: Field, #[prop(optional)] emoji: bool) -> impl IntoView {
    let fmt = move |before: &'static str, after: &'static str| move |_| field.wrap(before, after);
    let c = expect_context::<Ctx>();
    let hint = move |name: &'static str, action: Action| {
        move || format!("{name} ({})", c.settings.with(|s| keys::shown(&s.shortcuts, action)))
    };
    view! {
        <div class="composer-toolbar" on:mousedown=|e: ev::MouseEvent| e.prevent_default()>
            <button class="fmt" title=hint(tr().fmt_bold, Action::Bold) on:click=fmt("**", "**")><Icon icon=I::Bold size=16/></button>
            <button class="fmt" title=hint(tr().fmt_italic, Action::Italic) on:click=fmt("__", "__")><Icon icon=I::Italic size=16/></button>
            <button class="fmt" title=tr().fmt_underline on:click=fmt("++", "++")><Icon icon=I::Underline size=16/></button>
            <button class="fmt" title=hint(tr().fmt_strike, Action::Strike) on:click=fmt("~~", "~~")><Icon icon=I::Strike size=16/></button>
            <span class="sep"></span>
            <button class="fmt" title=hint(tr().fmt_link, Action::Link) on:click=move |_| field.open_link()><Icon icon=I::Link size=16/></button>
            <span class="sep"></span>
            <button class="fmt" title=tr().fmt_code on:click=fmt("`", "`")><Icon icon=I::Code size=16/></button>
            <button class="fmt" title=tr().fmt_code_block on:click=fmt("```\n", "\n```")><Icon icon=I::CodeBlock size=16/></button>
            {emoji.then(|| view! {
                <span class="sep"></span>
                <EmojiButton field class="fmt" size=16/>
            })}
        </div>
        {move || field.link.get().map(|target| view! { <LinkDialog field target/> })}
    }
}

/// "Add link", as in Slack: the caption (the selected text) and the address; for the link the
/// caret is in, "Edit link" that can also remove it.
#[component]
fn LinkDialog(field: Field, target: LinkTarget) -> impl IntoView {
    let caption = RwSignal::new(target.caption.clone());
    let address = RwSignal::new(target.address.clone());
    let existing = target.existing;
    let target = StoredValue::new(target);
    let made = move || target.with_value(|t| t.save(&caption.get(), &address.get()));
    let save = move || {
        if let Some(made) = target.with_value(|t| t.save(&caption.get_untracked(), &address.get_untracked())) {
            field.close_link(Some(made));
        }
    };
    let enter = move |e: ev::KeyboardEvent| {
        if e.key() == "Enter" {
            e.prevent_default();
            save();
        }
    };
    // Esc closes this dialog only (the App handler leaves nested dialogs alone).
    scoped_window_listener(ev::keydown, move |e| {
        if e.key() == "Escape" {
            field.close_link(None);
        }
    });
    let caption_ref = NodeRef::<html::Input>::new();
    let address_ref = NodeRef::<html::Input>::new();
    // The address, when the caption is there already, as in Slack.
    Effect::new(move |_| {
        let input = if caption.get_untracked().is_empty() {
            caption_ref.get()
        } else {
            address_ref.get()
        };
        if let Some(input) = input {
            let _ = input.focus();
        }
    });
    view! {
        <Portal>
            <Modal nested=true on_close=Callback::new(move |_| field.close_link(None))>
                <header>
                    <h2>{if existing { tr().link_edit } else { tr().link_add }}</h2>
                    <button class="icon-btn" title=tr().close on:click=move |_| field.close_link(None)><Icon icon=I::X/></button>
                </header>
                <label class="field-label">{tr().link_text}</label>
                <input class="text-input" node_ref=caption_ref prop:value=move || caption.get()
                    on:input=move |e| caption.set(event_target_value(&e)) on:keydown=enter/>
                <label class="field-label">{tr().link_address}</label>
                <input class="text-input" node_ref=address_ref placeholder="https://" prop:value=move || address.get()
                    on:input=move |e| address.set(event_target_value(&e)) on:keydown=enter/>
                <div class="modal-actions">
                    {existing.then(|| view! {
                        <button class="btn" on:click=move |_| field.close_link(Some(target.with_value(LinkTarget::remove)))>
                            {tr().link_remove}
                        </button>
                        <span class="spacer"></span>
                    })}
                    <button class="btn" on:click=move |_| field.close_link(None)>{tr().cancel}</button>
                    <button class="btn primary" disabled=move || made().is_none() on:click=move |_| save()>{tr().save}</button>
                </div>
            </Modal>
        </Portal>
    }
}

/// Files pasted or dropped into a message are attached to it, as with "+": the app keeps their
/// contents until the message goes. `thread` is the parent of the thread whose field takes them,
/// `None` for the chat's own field. Returns whether there were any.
fn attach(c: Ctx, data: Option<web_sys::DataTransfer>, thread: Option<Timestamp>) -> bool {
    let files: Vec<(String, web_sys::Blob)> = data
        .and_then(|d| d.files())
        .map(|list| {
            (0..list.length())
                .filter_map(|i| list.get(i))
                .map(|f| (file_name(&f.name(), &f.type_()), f.into()))
                .collect()
        })
        .unwrap_or_default();
    if files.is_empty() {
        return false;
    }
    if !c.live {
        c.error.set(Some(tr().only_in_app_files.into()));
        return true;
    }
    let chat = c.current.get_untracked();
    spawn_local(keep_all(c, chat, thread, files));
    true
}

/// Hands the `files` (name and contents) to the app and attaches them to the message in `chat`
/// (in the thread of `thread`). A large file takes a while to read: it goes to the chat or thread
/// it was pasted in, even if the user has moved on.
async fn keep_all(c: Ctx, chat: ChatId, thread: Option<Timestamp>, files: Vec<(String, web_sys::Blob)>) {
    for (name, blob) in files {
        let kept = match wasm_bindgen_futures::JsFuture::from(blob.array_buffer()).await {
            Ok(data) => bridge::keep_file(&name, data.unchecked_ref()).await,
            Err(e) => Err(format!("{name}: {e:?}")),
        };
        match kept {
            Ok(file) => crate::ops::attach_files(c, chat.clone(), thread, vec![file]),
            Err(e) => return c.error.set(Some(e)),
        }
    }
}

/// Files pasted into a message are attached to it, unless they come with formatted text: a table
/// copied from a spreadsheet or a document brings a picture of itself along, and then the text is
/// what is meant. `thread` as in [`attach`]. Returns whether the paste was taken.
pub fn attach_pasted(c: Ctx, e: &ev::ClipboardEvent, thread: Option<Timestamp>) -> bool {
    let Some(data) = e.clipboard_data() else { return false };
    let has = |kind: &str| data.get_data(kind).is_ok_and(|t| !t.trim().is_empty());
    if has("text/plain") && has("text/html") {
        return false;
    }
    if attach(c, Some(data.clone()), thread) {
        e.prevent_default();
        return true;
    }
    // Spaces and line breaks alone are pasted too.
    let any = |kind: &str| data.get_data(kind).is_ok_and(|t| !t.is_empty());
    if any("text/plain") || any("text/html") || any("text/uri-list") || !c.live {
        return false;
    }
    // Nothing the field could paste: the WebKitGTK the AppImage carries gives a picture alone in
    // the clipboard (a screenshot) to the paste event neither as a file nor as a type, but the
    // Clipboard API, asked in the paste, reads it.
    e.prevent_default();
    let read = window().navigator().clipboard().read();
    let chat = c.current.get_untracked();
    spawn_local(async move {
        let Ok(items) = wasm_bindgen_futures::JsFuture::from(read).await else {
            return;
        };
        let mut files = Vec::new();
        for item in js_sys::Array::from(&items).iter() {
            let item: web_sys::ClipboardItem = item.unchecked_into();
            let types: Vec<String> = item.types().iter().filter_map(|t| t.as_string()).collect();
            let Some(kind) = picture_type(&types) else { continue };
            if let Ok(blob) = wasm_bindgen_futures::JsFuture::from(item.get_type(kind)).await {
                files.push((file_name("", kind), blob.unchecked_into()));
            }
        }
        keep_all(c, chat, thread, files).await;
    });
    true
}

/// The type a clipboard item offering `types` is taken as a picture in: PNG if it is one of them,
/// as the copy loses nothing, else the first picture type; `None` when it is no picture.
fn picture_type(types: &[String]) -> Option<&str> {
    let picture = |t: &&String| t.starts_with("image/");
    types
        .iter()
        .find(|t| t.as_str() == "image/png")
        .or_else(|| types.iter().find(picture))
        .map(String::as_str)
}

/// Where files dropped onto the window go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DropZone {
    /// The chat: its feed and message field. Files are attached to the message.
    Chat,
    /// The thread pane. Files are attached to the reply.
    Thread,
}

impl DropZone {
    /// The parent of the thread whose field takes the files, `None` for the chat's own field.
    pub fn thread(self, c: Ctx) -> Option<Timestamp> {
        match self {
            DropZone::Chat => None,
            DropZone::Thread => c.thread.get_untracked(),
        }
    }
}

/// The drop zone under the point `(x, y)` of the page, in CSS pixels; `None` for the rest of the
/// window (the sidebar, the headers), where a drop is ignored, as in Slack.
pub fn drop_zone(x: f64, y: f64) -> Option<DropZone> {
    let el = document().element_from_point(x as f32, y as f32)?;
    if el.closest(".thread-pane").ok().flatten().is_some_and(|p| has_field(&p)) {
        return Some(DropZone::Thread);
    }
    el.closest("main.main")
        .ok()
        .flatten()
        .filter(has_field)
        .map(|_| DropZone::Chat)
}

/// Whether the area has a message field: the thread pane has none while it shows a profile. The field of
/// a plugin's chat takes no files: they would go to the chat left behind it.
fn has_field(area: &web_sys::Element) -> bool {
    area.query_selector(".composer-wrap:not(.plugin-wrap)")
        .ok()
        .flatten()
        .is_some()
}

/// [`drop_zone`] for a point in logical pixels of the window, as the app reports a drag from a
/// file manager: CSS pixels times the zoom. Not `devicePixelRatio`: it holds the screen's scale too.
pub fn drop_zone_logical(c: Ctx, x: f64, y: f64) -> Option<DropZone> {
    let zoom = (f64::from(c.settings.with_untracked(|s| s.zoom)) / 100.0).max(0.1);
    drop_zone(x / zoom, y / zoom)
}

/// Frames the chat or the thread pane the files dragged over it will be attached to; `None` takes
/// the frame away.
pub fn highlight_drop(zone: Option<DropZone>) {
    let frame = |selector: &str, on: bool| {
        if let Ok(list) = document().query_selector_all(selector) {
            for el in (0..list.length()).filter_map(|i| list.get(i)?.dyn_into::<web_sys::Element>().ok()) {
                let _ = el.class_list().toggle_with_force("drop-target", on && has_field(&el));
            }
        }
    };
    frame("main.main", zone == Some(DropZone::Chat));
    frame(".thread-pane", zone == Some(DropZone::Thread));
}

/// Drag and drop onto the chat: the files that reach the page (a picture dragged out of another
/// program) are attached to the message. Files from a file manager do not get here: the app takes
/// them itself and sends `mostik://files`.
pub fn attach_dropped(c: Ctx) {
    let has_files = |e: &web_sys::DragEvent| {
        e.data_transfer()
            .is_some_and(|d| d.types().includes(&"Files".into(), 0))
    };
    // Over the chat or the thread pane the drop is taken; elsewhere the browser shows that it is not.
    scoped_window_listener(ev::dragover, move |e| {
        if !has_files(&e) {
            return;
        }
        let zone = drop_zone(e.client_x().into(), e.client_y().into());
        highlight_drop(zone);
        if zone.is_some() {
            e.prevent_default();
        }
    });
    // Leaving the window: no element takes the drag next.
    scoped_window_listener(ev::dragleave, |e| {
        if e.related_target().is_none() {
            highlight_drop(None);
        }
    });
    scoped_window_listener(ev::drop, move |e| {
        highlight_drop(None);
        let Some(zone) = drop_zone(e.client_x().into(), e.client_y().into()) else {
            return;
        };
        if attach(c, e.data_transfer(), zone.thread(c)) {
            e.prevent_default();
        }
    });
}

/// The name a pasted file goes with: its own, or `image.png` and the like for a picture from the
/// clipboard, which may have none.
fn file_name(name: &str, kind: &str) -> String {
    if !name.trim().is_empty() {
        return name.to_owned();
    }
    let (base, sub) = kind.split_once('/').unwrap_or_default();
    let base = if base == "image" { "image" } else { "file" };
    match sub.split(['+', ';']).next().filter(|e| !e.is_empty()) {
        Some(ext) => format!("{base}.{ext}"),
        None => base.to_owned(),
    }
}

/// Whether `e` is the undo (`Some(true)`) or redo (`Some(false)`) of the message field. Such keys
/// cannot be given to another action in "Preferences".
pub fn undo_shortcut(e: &ev::KeyboardEvent) -> Option<bool> {
    let mac = crate::settings::on_mac();
    let command = if mac { e.meta_key() } else { e.ctrl_key() };
    if !command || e.alt_key() {
        return None;
    }
    match undo_letter(&e.key(), &e.code())? {
        'z' => Some(!e.shift_key()),
        'y' if !e.shift_key() && !mac => Some(false),
        _ => None,
    }
}

/// The letter of an undo or redo key: `z` or `y`. By the layout, as the other shortcuts
/// ([`crate::keys::letter`]): on QWERTZ (German, Czech) the Z is where QWERTY has Y.
fn undo_letter(key: &str, code: &str) -> Option<char> {
    crate::keys::letter(key, code).filter(|l| matches!(l, 'z' | 'y'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field that has the focus back by Tab has its caret where it was, not before the text; with another
    /// draft put in meanwhile, after it.
    #[test]
    fn the_caret_comes_back_where_it_was() {
        let left = (5, 5, "hello world".to_owned());
        let (none, start) = ((None, None), (Some(0), Some(0)));
        // WebKit has no selection in the field yet, Chromium has put it at the start.
        assert_eq!(put_back(none, 0, Some(&left), "hello world"), Some((5, 5)));
        assert_eq!(put_back(start, 0, Some(&left), "hello world"), Some((5, 5)));
        assert_eq!(
            put_back(start, 0, Some(&(2, 7, left.2.clone())), "hello world"),
            Some((2, 7))
        );
        // Another text, or a field not used yet: its end.
        assert_eq!(put_back(start, 0, Some(&left), "draft"), Some((5, 5)));
        assert_eq!(put_back(none, 0, None, "да 👍"), Some((5, 5)));
        // Left at the start, put somewhere already, or empty: as it is.
        assert_eq!(put_back(start, 0, Some(&(0, 0, left.2.clone())), "hello world"), None);
        assert_eq!(put_back((Some(3), Some(4)), 0, Some(&left), "hello world"), None);
        assert_eq!(put_back(none, 0, Some(&left), ""), None);
        // The start of a text that begins with bold is past its hidden marker for Chromium.
        let bold = (13, 13, "**bold** text".to_owned());
        assert_eq!(put_back((Some(2), Some(2)), 2, Some(&bold), &bold.2), Some((13, 13)));
        assert_eq!(put_back((Some(3), Some(3)), 2, Some(&bold), &bold.2), None);
    }

    #[test]
    fn pasted_files_get_a_name() {
        assert_eq!(file_name("shot.png", "image/png"), "shot.png");
        assert_eq!(file_name("", "image/png"), "image.png");
        assert_eq!(file_name("", "image/svg+xml"), "image.svg");
        assert_eq!(file_name("", "application/pdf"), "file.pdf");
        assert_eq!(file_name("", ""), "file");
    }

    #[test]
    fn a_clipboard_picture_is_taken_as_png_first() {
        let types = |list: &[&str]| list.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>();
        assert_eq!(picture_type(&types(&["image/jpeg", "image/png"])), Some("image/png"));
        assert_eq!(picture_type(&types(&["text/plain", "image/webp"])), Some("image/webp"));
        assert_eq!(picture_type(&types(&["text/plain", "text/html"])), None);
    }

    #[test]
    fn undo_follows_the_layout() {
        use super::undo_letter;
        // QWERTY, and QWERTZ where the Z is on `KeyY`.
        assert_eq!(undo_letter("z", "KeyZ"), Some('z'));
        assert_eq!(undo_letter("z", "KeyY"), Some('z'));
        assert_eq!(undo_letter("y", "KeyZ"), Some('y'));
        assert_eq!(undo_letter("Z", "KeyY"), Some('z'));
        // Russian: by the key's place.
        assert_eq!(undo_letter("я", "KeyZ"), Some('z'));
        assert_eq!(undo_letter("н", "KeyY"), Some('y'));
        // Other keys, Latin or not.
        assert_eq!(undo_letter("x", "KeyZ"), None);
        assert_eq!(undo_letter("ч", "KeyX"), None);
        assert_eq!(undo_letter("Unidentified", "KeyQ"), None);
        // Dvorak: the key in the place of Z types `;`.
        assert_eq!(undo_letter(";", "KeyZ"), None);
    }
}
