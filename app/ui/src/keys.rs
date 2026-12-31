//! Keyboard shortcuts, as in Slack: Cmd on macOS where Ctrl is elsewhere, their keys written as the
//! system writes them (`⇧⌘X` on macOS, `Ctrl+Shift+X` elsewhere), and the user's own keys for the
//! [`Action`]s, set in "Preferences → Advanced".

use std::cell::RefCell;
use std::collections::BTreeMap;

use leptos::ev::KeyboardEvent;

use crate::i18n::tr;
use crate::settings::{on_linux, on_mac};

/// The modifier of the app's shortcuts is held: Cmd on macOS, Ctrl elsewhere. On macOS Ctrl stays
/// the text field's: there Ctrl+B, Ctrl+K and the like move the caret and delete text.
pub fn command(e: &KeyboardEvent) -> bool {
    if on_mac() { e.meta_key() } else { e.ctrl_key() }
}

/// Cmd+Enter on macOS, Ctrl+Enter elsewhere, outside text composition.
pub fn command_enter(e: &KeyboardEvent) -> bool {
    is_command_enter(&e.key(), command(e), e.is_composing())
}

fn is_command_enter(key: &str, command: bool, composing: bool) -> bool {
    key == "Enter" && command && !composing
}

/// Keys that cannot be changed, as this platform writes them. `keys` is written as on Windows and
/// Linux, the key last: `"Ctrl+Enter"`, `"Shift+Enter"`; its Ctrl is the [`command`] modifier.
pub fn label(keys: &str) -> String {
    written(keys, on_mac())
}

/// Modifiers in the order macOS menus show them; Ctrl of [`label`] is Cmd there.
const MAC_MODIFIERS: [(&str, &str); 3] = [("Alt", "⌥"), ("Shift", "⇧"), ("Ctrl", "⌘")];

fn written(keys: &str, mac: bool) -> String {
    if !mac {
        return keys.to_owned();
    }
    let (modifiers, key) = keys.rsplit_once('+').unwrap_or(("", keys));
    let held: Vec<&str> = modifiers.split('+').collect();
    let mut out: String = MAC_MODIFIERS
        .iter()
        .filter(|(name, _)| held.contains(name))
        .map(|(_, symbol)| *symbol)
        .collect();
    out.push_str(match key {
        "Enter" => "↩",
        key => key,
    });
    out
}

/// The keys that send a message and those that start a new line, by "Preferences → Advanced".
pub fn send_and_newline(enter_sends: bool) -> (String, String) {
    if enter_sends {
        (label("Enter"), label("Shift+Enter"))
    } else {
        (label("Ctrl+Enter"), label("Enter"))
    }
}

/// Enter sends the message, rather than starting a new line. With Enter sending, Shift+Enter (or
/// Ctrl+Enter, as before) starts a new line; otherwise the [`command`] modifier with it sends.
pub fn enter_sends_message(e: &KeyboardEvent, enter_sends: bool) -> bool {
    if enter_sends {
        !e.shift_key() && !e.ctrl_key()
    } else {
        command(e)
    }
}

/// What a shortcut the user can change does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Search,
    Back,
    Forward,
    Preferences,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Bold,
    Italic,
    Strike,
    Link,
}

impl Action {
    pub const ALL: [Self; 11] = [
        Self::Search,
        Self::Back,
        Self::Forward,
        Self::Preferences,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomReset,
        Self::Bold,
        Self::Italic,
        Self::Strike,
        Self::Link,
    ];

    /// Its key among the user's shortcuts in the settings.
    pub fn id(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Back => "back",
            Self::Forward => "forward",
            Self::Preferences => "preferences",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::ZoomReset => "zoom_reset",
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Strike => "strike",
            Self::Link => "link",
        }
    }

    /// Its name in the list of shortcuts.
    pub fn name(self) -> &'static str {
        let t = tr();
        match self {
            Self::Search => t.sc_search,
            Self::Back => t.back,
            Self::Forward => t.forward,
            Self::Preferences => t.preferences,
            Self::ZoomIn => t.sc_zoom_in,
            Self::ZoomOut => t.sc_zoom_out,
            Self::ZoomReset => t.sc_zoom_reset,
            Self::Bold => t.fmt_bold,
            Self::Italic => t.fmt_italic,
            Self::Strike => t.fmt_strike,
            Self::Link => t.fmt_link,
        }
    }

    /// The standard keys, the one shown first, as in Slack. Back and forward are Alt+← / Alt+→,
    /// and Cmd+[ / Cmd+] on macOS, where Option+arrows in a text field move the caret by word. On
    /// Linux "Add link" is shown with K: GTK and IBus take Ctrl+Shift+U for typing a character by
    /// its Unicode code, and it never reaches the page.
    fn standard(self, mac: bool, linux: bool) -> Vec<Shortcut> {
        let cmd = |code: &str| Shortcut::command(code, false, mac);
        let cmd_shift = |code: &str| Shortcut::command(code, true, mac);
        let alt = |code: &str| Shortcut {
            alt: true,
            ..Shortcut::key(code)
        };
        let meta = |code: &str| Shortcut {
            meta: true,
            ..Shortcut::key(code)
        };
        let history = |arrow: &str, bracket: &str| {
            if mac {
                vec![meta(bracket), alt(arrow)]
            } else {
                vec![alt(arrow), meta(bracket)]
            }
        };
        match self {
            Self::Search => vec![cmd("KeyK")],
            Self::Back => history("ArrowLeft", "BracketLeft"),
            Self::Forward => history("ArrowRight", "BracketRight"),
            Self::Preferences => vec![cmd("Comma")],
            Self::ZoomIn => vec![cmd("Equal"), cmd_shift("Equal"), cmd("NumpadAdd")],
            Self::ZoomOut => vec![cmd("Minus"), cmd_shift("Minus"), cmd("NumpadSubtract")],
            Self::ZoomReset => vec![cmd("Digit0"), cmd("Numpad0")],
            Self::Bold => vec![cmd("KeyB")],
            Self::Italic => vec![cmd("KeyI")],
            Self::Strike => vec![cmd_shift("KeyX")],
            Self::Link if linux => vec![cmd_shift("KeyK"), cmd_shift("KeyU")],
            Self::Link => vec![cmd_shift("KeyU"), cmd_shift("KeyK")],
        }
    }

    /// The standard keys pressed: as the app took them before they could be changed. A letter
    /// goes by the letter the key stands for ([`is_key`]). Zoom goes by the character, so that it
    /// works where `=` is on another key.
    fn standard_pressed(self, e: &KeyboardEvent) -> bool {
        if e.get_modifier_state("AltGraph") {
            return false;
        }
        let cmd = command(e) && !e.alt_key();
        let (key, code) = (e.key(), e.code());
        let on = |want: &str| is_key(&key, &code, want);
        let history = |arrow: &str, bracket: &str| {
            (e.alt_key() && !e.ctrl_key() && key == arrow && !(on_mac() && in_text_field()))
                || (e.meta_key() && !e.shift_key() && on(bracket))
        };
        match self {
            Self::Search => cmd && !e.shift_key() && on("KeyK"),
            Self::Back => history("ArrowLeft", "BracketLeft"),
            Self::Forward => history("ArrowRight", "BracketRight"),
            Self::Preferences => cmd && !e.shift_key() && on("Comma"),
            Self::ZoomIn => cmd && matches!(key.as_str(), "=" | "+"),
            Self::ZoomOut => cmd && matches!(key.as_str(), "-" | "_"),
            Self::ZoomReset => cmd && key == "0",
            Self::Bold => cmd && !e.shift_key() && on("KeyB"),
            Self::Italic => cmd && !e.shift_key() && on("KeyI"),
            Self::Strike => cmd && e.shift_key() && on("KeyX"),
            Self::Link => cmd && e.shift_key() && (on("KeyU") || on("KeyK")),
        }
    }
}

/// Whether the focus is in a text field: an input, a text area or an editable element.
fn in_text_field() -> bool {
    leptos::prelude::document().active_element().is_some_and(|el| {
        matches!(el.tag_name().as_str(), "INPUT" | "TEXTAREA")
            || wasm_bindgen::JsCast::dyn_ref::<web_sys::HtmlElement>(&el).is_some_and(|el| el.is_content_editable())
    })
}

/// The Latin letter, lowercase, a key that types `key` in its place `code` stands for in a
/// shortcut: the one it types, as text editors take it (on Dvorak the C is where QWERTY has I, on
/// QWERTZ the Z is where it has Y), and in a non-Latin layout the one of its place, so shortcuts
/// work there too (in Russian the K key gives "л"). None for a key that types something else (`;`
/// where QWERTY has Z on Dvorak) or has no letter. The German ß is a letter of its own: it is where QWERTY
/// has `-`, which that layout types with another key.
pub fn letter(key: &str, code: &str) -> Option<char> {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => Some(c.to_ascii_lowercase()),
        // Not the ß a Mac types with Option+S.
        (Some('ß' | 'ẞ'), None) if place_letter(code).is_none() => Some('ß'),
        (Some(c), None) if !c.is_alphabetic() => None,
        _ => place_letter(code),
    }
}

/// The letter of a key's place: `i` for `KeyI`.
fn place_letter(code: &str) -> Option<char> {
    let mut chars = code.strip_prefix("Key")?.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => Some(c.to_ascii_lowercase()),
        _ => None,
    }
}

/// Whether a key that types `key` in its place `code` is the key `want` of a shortcut: the one
/// [`shortcut_code`] names, as [`Shortcut::of`] saves it. So a key is one key of a shortcut, never
/// two: `,` where QWERTY has W on Dvorak is W, not also `,` (#75).
fn is_key(key: &str, code: &str, want: &str) -> bool {
    shortcut_code(key, code) == want
}

/// The key a shortcut keeps for a key that types `key` in its place `code`: `KeyC` for the
/// [`letter`] it stands for; the place of a QWERTY key with the sign it types (`Comma` for `,`,
/// where QWERTY has W on Dvorak, and for `<` over it), so a sign follows the layout as a letter
/// does; else its place (`Comma` for the Russian Б, `F5`). The keypad keeps its own keys
/// (`NumpadDivide`, not `Slash`).
fn shortcut_code(key: &str, code: &str) -> String {
    if code.starts_with("Numpad") {
        return code.to_owned();
    }
    if let Some(l) = letter(key, code) {
        return format!("Key{}", l.to_ascii_uppercase());
    }
    let mut chars = key.chars();
    let sign = match (chars.next(), chars.next()) {
        (Some(c), None) => sign_place(c),
        _ => None,
    };
    sign.unwrap_or(code).to_owned()
}

/// The place of the QWERTY key that types `sign`, with Shift or without.
fn sign_place(sign: char) -> Option<&'static str> {
    Some(match sign {
        ',' | '<' => "Comma",
        '.' | '>' => "Period",
        '/' | '?' => "Slash",
        ';' | ':' => "Semicolon",
        '\'' | '"' => "Quote",
        '[' | '{' => "BracketLeft",
        ']' | '}' => "BracketRight",
        '\\' | '|' => "Backslash",
        '-' | '_' => "Minus",
        '=' | '+' => "Equal",
        '`' | '~' => "Backquote",
        _ => return None,
    })
}

/// A key and the modifiers held with it. A key is taken by the letter or sign it types where it
/// has one, else by its place (`KeyboardEvent.code`), see [`shortcut_code`], so a shortcut works
/// in any keyboard layout. Saved as `Ctrl+Shift+KeyX`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Shortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Cmd on macOS, the Windows or Super key elsewhere.
    pub meta: bool,
    pub code: String,
}

/// Keys that are only modifiers: a shortcut needs one more.
const MODIFIER_CODES: [&str; 13] = [
    "ShiftLeft",
    "ShiftRight",
    "ControlLeft",
    "ControlRight",
    "AltLeft",
    "AltRight",
    "MetaLeft",
    "MetaRight",
    "OSLeft",
    "OSRight",
    "CapsLock",
    "Fn",
    "FnLock",
];

impl Shortcut {
    fn key(code: &str) -> Self {
        Self {
            code: code.to_owned(),
            ..Self::default()
        }
    }

    /// `code` with the [`command`] modifier of the platform.
    fn command(code: &str, shift: bool, mac: bool) -> Self {
        Self {
            ctrl: !mac,
            meta: mac,
            shift,
            ..Self::key(code)
        }
    }

    /// The keys of `e`; none while only modifiers are down.
    pub fn of(e: &KeyboardEvent) -> Option<Self> {
        let code = shortcut_code(&e.key(), &e.code());
        Self::from_parts(code, e.ctrl_key(), e.alt_key(), e.shift_key(), e.meta_key())
    }

    /// Whether `e` is these keys (see [`is_key`]).
    fn matches(&self, e: &KeyboardEvent) -> bool {
        self.matches_parts(
            &e.key(),
            &e.code(),
            [e.ctrl_key(), e.alt_key(), e.shift_key(), e.meta_key()],
            e.get_modifier_state("AltGraph"),
        )
    }

    /// Whether a key that types `key` in its place `code`, with Ctrl, Alt, Shift and Meta `held`
    /// as given, is these keys. AltGr may also report Ctrl+Alt while typing a character.
    fn matches_parts(&self, key: &str, code: &str, held: [bool; 4], alt_graph: bool) -> bool {
        !alt_graph && held == [self.ctrl, self.alt, self.shift, self.meta] && is_key(key, code, &self.code)
    }

    /// Whether `e` is these keys by the key's place alone (see [`Shortcut::matches_place_parts`]).
    fn matches_place(&self, e: &KeyboardEvent) -> bool {
        self.matches_place_parts(
            &e.key(),
            &e.code(),
            [e.ctrl_key(), e.alt_key(), e.shift_key(), e.meta_key()],
            e.get_modifier_state("AltGraph"),
        )
    }

    /// Whether a key that types `key` in its place `code` is these keys by its place: a key with no
    /// letter set in one layout that types another sign in the layout now on, as `/` set in
    /// English is `.` in Russian, and Shift+2 (`@`) is `"` (#81). Never a key that types a Latin
    /// letter: that one goes by the letter, so a shortcut does not take copy or paste away (#75). But ß
    /// does: keys set with it before it was a letter of its own are saved by its place, and those set with it
    /// now work in the layouts where that key types `-`.
    fn matches_place_parts(&self, key: &str, code: &str, held: [bool; 4], alt_graph: bool) -> bool {
        !alt_graph
            && held == [self.ctrl, self.alt, self.shift, self.meta]
            && match letter(key, code) {
                None if self.code == "Keyß" => code == "Minus",
                None | Some('ß') => code == self.code && !self.code.starts_with("Key"),
                Some(_) => false,
            }
    }

    fn from_parts(code: String, ctrl: bool, alt: bool, shift: bool, meta: bool) -> Option<Self> {
        if code.is_empty() || code.contains('+') || MODIFIER_CODES.contains(&code.as_str()) {
            return None;
        }
        Some(Self {
            ctrl,
            alt,
            shift,
            meta,
            code,
        })
    }

    /// How it is saved: the modifiers held, then the key's code.
    pub fn spec(&self) -> String {
        let mut out = String::new();
        for (held, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
            (self.meta, "Meta+"),
        ] {
            if held {
                out.push_str(name);
            }
        }
        out.push_str(&self.code);
        out
    }

    /// A shortcut saved by [`Shortcut::spec`]; nothing for one this version cannot read.
    pub fn parse(spec: &str) -> Option<Self> {
        let (modifiers, code) = spec.rsplit_once('+').unwrap_or(("", spec));
        let mut s = Self::from_parts(code.to_owned(), false, false, false, false)?;
        for name in modifiers.split('+').filter(|m| !m.is_empty()) {
            match name {
                "Ctrl" => s.ctrl = true,
                "Alt" => s.alt = true,
                "Shift" => s.shift = true,
                "Meta" => s.meta = true,
                _ => return None,
            }
        }
        Some(s)
    }

    /// As this platform writes it: `⇧⌘X` on macOS, `Ctrl+Shift+X` on Linux and Windows.
    pub fn label(&self) -> String {
        self.written(on_mac(), on_linux())
    }

    fn written(&self, mac: bool, linux: bool) -> String {
        let key = key_name(&self.code, mac);
        if mac {
            let mut out = String::new();
            for (held, symbol) in [(self.ctrl, "⌃"), (self.alt, "⌥"), (self.shift, "⇧"), (self.meta, "⌘")] {
                if held {
                    out.push_str(symbol);
                }
            }
            return out + &key;
        }
        let meta = if linux { "Super" } else { "Win" };
        let mut parts: Vec<&str> = [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.meta, meta),
        ]
        .into_iter()
        .filter(|(held, _)| *held)
        .map(|(_, name)| name)
        .collect();
        parts.push(&key);
        parts.join("+")
    }

    fn has_modifier(&self) -> bool {
        self.ctrl || self.alt || self.meta
    }
}

/// The name of a key by its code, as the key is labelled.
fn key_name(code: &str, mac: bool) -> String {
    if let Some(letter) = code.strip_prefix("Key") {
        return letter.to_owned();
    }
    if let Some(digit) = code.strip_prefix("Digit") {
        return digit.to_owned();
    }
    if let Some(key) = code.strip_prefix("Numpad") {
        let key = match key {
            "Add" => "+",
            "Subtract" => "-",
            "Multiply" => "*",
            "Divide" => "/",
            "Decimal" => ".",
            "Enter" if mac => "↩",
            key => key,
        };
        return format!("Num {key}");
    }
    let name = match code {
        "Equal" => "=",
        "Minus" => "-",
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        "Backslash" | "IntlBackslash" => "\\",
        "Semicolon" => ";",
        "Quote" => "'",
        "BracketLeft" => "[",
        "BracketRight" => "]",
        "Backquote" => "`",
        "ArrowLeft" => "←",
        "ArrowRight" => "→",
        "ArrowUp" => "↑",
        "ArrowDown" => "↓",
        "Enter" if mac => "↩",
        "Backspace" if mac => "⌫",
        "Delete" if mac => "⌦",
        "Tab" if mac => "⇥",
        "Escape" => "Esc",
        code => code,
    };
    name.to_owned()
}

/// Why new keys were not taken for an action.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// A key without Ctrl, Alt or Cmd would fire while typing.
    NeedModifier,
    /// The system's or a text field's: copy, paste, undo, Enter, the macOS app menu.
    System,
    /// Already the keys of another action.
    Taken(Action),
}

impl Refusal {
    pub fn text(self) -> String {
        match self {
            Self::NeedModifier => tr().sc_need_modifier(on_mac()),
            Self::System => tr().sc_system.to_owned(),
            Self::Taken(other) => tr().sc_taken(other.name()),
        }
    }
}

/// The user's keys of `action` from the settings (`custom`), else its standard ones.
fn keys_of(custom: &BTreeMap<String, String>, action: Action, mac: bool, linux: bool) -> Vec<Shortcut> {
    match custom.get(action.id()).and_then(|spec| Shortcut::parse(spec)) {
        Some(own) => vec![own],
        None => action.standard(mac, linux),
    }
}

/// The keys of `action` as this platform writes them.
pub fn shown(custom: &BTreeMap<String, String>, action: Action) -> String {
    keys_of(custom, action, on_mac(), on_linux())
        .first()
        .map(Shortcut::label)
        .unwrap_or_default()
}

/// Whether `new` can become the keys of `action`.
pub fn check(new: &Shortcut, action: Action, custom: &BTreeMap<String, String>) -> Result<(), Refusal> {
    check_on(new, action, custom, on_mac(), on_linux())
}

fn check_on(
    new: &Shortcut,
    action: Action,
    custom: &BTreeMap<String, String>,
    mac: bool,
    linux: bool,
) -> Result<(), Refusal> {
    let function_key =
        new.code.len() > 1 && new.code.starts_with('F') && new.code[1..].bytes().all(|b| b.is_ascii_digit());
    if !new.has_modifier() && !function_key {
        return Err(Refusal::NeedModifier);
    }
    let command = if mac {
        new.meta && !new.ctrl
    } else {
        new.ctrl && !new.meta
    };
    let edit_key = matches!(new.code.as_str(), "KeyA" | "KeyC" | "KeyV" | "KeyX" | "KeyZ" | "KeyY");
    let mac_menu = mac && new.meta && matches!(new.code.as_str(), "KeyQ" | "KeyW" | "KeyH" | "KeyM");
    let fixed_key = matches!(new.code.as_str(), "Enter" | "NumpadEnter" | "Escape" | "Tab");
    let alt_gr_letter = new.ctrl && new.alt && new.code.starts_with("Key");
    let close_window = new.alt && new.code == "F4";
    if (command && !new.alt && edit_key) || mac_menu || fixed_key || alt_gr_letter || close_window {
        return Err(Refusal::System);
    }
    // One of the standard keys brings all of them back ([`assign_on`]).
    if action.standard(mac, linux).contains(new) {
        check_restore_on(action, custom, mac, linux)?;
    }
    let text_navigation = (new.ctrl && !new.alt || mac && (new.meta || new.alt))
        && matches!(
            new.code.as_str(),
            "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" | "Backspace" | "Delete"
        );
    match Action::ALL
        .into_iter()
        .find(|&other| other != action && keys_of(custom, other, mac, linux).contains(new))
    {
        Some(other) => Err(Refusal::Taken(other)),
        // The standard Mac history aliases already leave these keys to text fields.
        None if text_navigation && !action.standard(mac, linux).contains(new) => Err(Refusal::System),
        None => Ok(()),
    }
}

/// Whether the standard keys of `action` can come back: none of them is now the user's keys of
/// another action, which would leave `action` shown with keys that do nothing.
pub fn check_restore(action: Action, custom: &BTreeMap<String, String>) -> Result<(), Refusal> {
    check_restore_on(action, custom, on_mac(), on_linux())
}

fn check_restore_on(action: Action, custom: &BTreeMap<String, String>, mac: bool, linux: bool) -> Result<(), Refusal> {
    let standard = action.standard(mac, linux);
    let taken = |other: Action| {
        other != action
            && custom
                .get(other.id())
                .and_then(|spec| Shortcut::parse(spec))
                .is_some_and(|own| standard.contains(&own))
    };
    match Action::ALL.into_iter().find(|&other| taken(other)) {
        Some(other) => Err(Refusal::Taken(other)),
        None => Ok(()),
    }
}

/// Makes `new` the keys of `action`; one of its standard keys brings the standard ones back.
pub fn assign(custom: &mut BTreeMap<String, String>, action: Action, new: &Shortcut) {
    assign_on(custom, action, new, on_mac(), on_linux());
}

fn assign_on(custom: &mut BTreeMap<String, String>, action: Action, new: &Shortcut, mac: bool, linux: bool) {
    if action.standard(mac, linux).contains(new) {
        custom.remove(action.id());
    } else {
        custom.insert(action.id().to_owned(), new.spec());
    }
}

thread_local! {
    /// The user's keys from the settings, for the key handlers, which run outside the components.
    static CUSTOM: RefCell<BTreeMap<String, String>> = const { RefCell::new(BTreeMap::new()) };
}

/// Takes the user's keys from the settings (see `apply_settings`).
pub fn set_custom(custom: &BTreeMap<String, String>) {
    CUSTOM.with(|c| *c.borrow_mut() = custom.clone());
}

/// The keys of `action` are pressed: the user's own, or the standard ones unless they are the
/// user's keys of another action. The user's own on a sign key also by the key's place, when the
/// key is no action's keys by what it types (see [`Shortcut::matches_place_parts`]).
pub fn pressed(e: &KeyboardEvent, action: Action) -> bool {
    CUSTOM.with(|custom| {
        let custom = custom.borrow();
        let own = |a: Action| custom.get(a.id()).and_then(|spec| Shortcut::parse(spec));
        let exactly = |a: Action| match own(a) {
            Some(keys) => keys.matches(e),
            None => {
                a.standard_pressed(e)
                    && !Action::ALL
                        .into_iter()
                        .any(|other| own(other).is_some_and(|keys| keys.matches(e)))
            }
        };
        exactly(action)
            || (own(action).is_some_and(|keys| keys.matches_place(e)) && !Action::ALL.into_iter().any(exactly))
    })
}

/// The keys are one of the window's shortcuts (search, back and forward, Preferences, zoom). A
/// message field leaves them alone: `Ctrl+↑` given to zoom must not also edit the last message.
pub fn window_shortcut(e: &KeyboardEvent) -> bool {
    [
        Action::Search,
        Action::Back,
        Action::Forward,
        Action::Preferences,
        Action::ZoomIn,
        Action::ZoomOut,
        Action::ZoomReset,
    ]
    .into_iter()
    .any(|action| pressed(e, action))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_enter_requires_the_modifier_and_no_composition() {
        assert!(is_command_enter("Enter", true, false));
        assert!(!is_command_enter("Enter", false, false));
        assert!(!is_command_enter("Enter", true, true));
        assert!(!is_command_enter("Escape", true, false));
    }

    #[test]
    fn keys_are_written_for_the_platform() {
        for keys in ["Ctrl+K", "Ctrl+Shift+X", "Ctrl+=", "Ctrl+-", "Shift+Enter", "Alt+←"] {
            assert_eq!(written(keys, false), keys);
        }
        assert_eq!(written("Ctrl+K", true), "⌘K");
        assert_eq!(written("Ctrl+Shift+X", true), "⇧⌘X");
        assert_eq!(written("Shift+Ctrl+U", true), "⇧⌘U");
        assert_eq!(written("Ctrl+=", true), "⌘=");
        assert_eq!(written("Ctrl+,", true), "⌘,");
        assert_eq!(written("Ctrl+Enter", true), "⌘↩");
        assert_eq!(written("Shift+Enter", true), "⇧↩");
        assert_eq!(written("Enter", true), "↩");
        assert_eq!(written("Esc", true), "Esc");
    }

    fn keys(spec: &str) -> Shortcut {
        Shortcut::parse(spec).unwrap()
    }

    #[test]
    fn shortcuts_are_saved_and_read_back() {
        for spec in [
            "Ctrl+KeyK",
            "Ctrl+Alt+Shift+Meta+Digit0",
            "Meta+BracketLeft",
            "F5",
            "Alt+ArrowLeft",
        ] {
            assert_eq!(keys(spec).spec(), spec);
        }
        assert_eq!(Shortcut::parse("Shift+Ctrl+KeyK"), Some(keys("Ctrl+Shift+KeyK")));
        assert_eq!(Shortcut::parse(""), None);
        assert_eq!(Shortcut::parse("Ctrl+"), None);
        assert_eq!(Shortcut::parse("Hyper+KeyK"), None);
        assert_eq!(Shortcut::parse("Ctrl+ShiftLeft"), None);
    }

    #[test]
    fn shortcuts_are_written_for_the_platform() {
        let mac = |spec: &str| keys(spec).written(true, false);
        let linux = |spec: &str| keys(spec).written(false, true);
        let windows = |spec: &str| keys(spec).written(false, false);
        assert_eq!(mac("Meta+KeyK"), "⌘K");
        assert_eq!(mac("Ctrl+Alt+Shift+Meta+KeyJ"), "⌃⌥⇧⌘J");
        assert_eq!(mac("Meta+BracketLeft"), "⌘[");
        assert_eq!(mac("Alt+ArrowLeft"), "⌥←");
        assert_eq!(mac("Meta+Enter"), "⌘↩");
        assert_eq!(linux("Ctrl+Shift+KeyX"), "Ctrl+Shift+X");
        assert_eq!(linux("Ctrl+Equal"), "Ctrl+=");
        assert_eq!(linux("Ctrl+Digit0"), "Ctrl+0");
        assert_eq!(linux("Ctrl+NumpadAdd"), "Ctrl+Num +");
        assert_eq!(linux("Alt+ArrowRight"), "Alt+→");
        assert_eq!(linux("Meta+KeyJ"), "Super+J");
        assert_eq!(windows("Meta+KeyJ"), "Win+J");
        assert_eq!(linux("F5"), "F5");
    }

    #[test]
    fn standard_keys_are_shown_for_the_platform() {
        let shown = |action: Action, mac: bool, linux: bool| action.standard(mac, linux)[0].written(mac, linux);
        assert_eq!(shown(Action::Search, true, false), "⌘K");
        assert_eq!(shown(Action::Search, false, true), "Ctrl+K");
        assert_eq!(shown(Action::Back, true, false), "⌘[");
        assert_eq!(shown(Action::Back, false, true), "Alt+←");
        assert_eq!(shown(Action::Preferences, true, false), "⌘,");
        assert_eq!(shown(Action::ZoomReset, false, false), "Ctrl+0");
        assert_eq!(shown(Action::Strike, true, false), "⇧⌘X");
        assert_eq!(shown(Action::Link, false, true), "Ctrl+Shift+K");
        assert_eq!(shown(Action::Link, false, false), "Ctrl+Shift+U");
        assert_eq!(shown(Action::Link, true, false), "⇧⌘U");
    }

    #[test]
    fn new_keys_are_checked() {
        let none = BTreeMap::new();
        let linux = |spec: &str, action: Action, custom: &BTreeMap<String, String>| {
            check_on(&keys(spec), action, custom, false, true)
        };
        let mac = |spec: &str, action: Action| check_on(&keys(spec), action, &none, true, false);
        assert_eq!(linux("Ctrl+KeyJ", Action::Search, &none), Ok(()));
        assert_eq!(linux("F6", Action::Search, &none), Ok(()));
        assert_eq!(linux("KeyJ", Action::Search, &none), Err(Refusal::NeedModifier));
        assert_eq!(linux("Shift+KeyJ", Action::Search, &none), Err(Refusal::NeedModifier));
        assert_eq!(linux("Ctrl+KeyC", Action::Bold, &none), Err(Refusal::System));
        assert_eq!(linux("Ctrl+Shift+KeyZ", Action::Bold, &none), Err(Refusal::System));
        assert_eq!(linux("Ctrl+Enter", Action::Bold, &none), Err(Refusal::System));
        assert_eq!(mac("Meta+KeyV", Action::Bold), Err(Refusal::System));
        assert_eq!(mac("Meta+KeyQ", Action::Search), Err(Refusal::System));
        // Ctrl+C on macOS is not copy.
        assert_eq!(mac("Ctrl+KeyC", Action::Search), Ok(()));
        // Taken by another action, its shown keys or the others it takes.
        assert_eq!(
            linux("Ctrl+KeyB", Action::Search, &none),
            Err(Refusal::Taken(Action::Bold))
        );
        assert_eq!(
            linux("Ctrl+Shift+KeyU", Action::Search, &none),
            Err(Refusal::Taken(Action::Link))
        );
        assert_eq!(mac("Alt+ArrowLeft", Action::Search), Err(Refusal::Taken(Action::Back)));
        // Its own standard keys are fine.
        assert_eq!(linux("Ctrl+KeyK", Action::Search, &none), Ok(()));
        // Keys given up by an action are free; the new keys of another are not.
        let mut custom = BTreeMap::new();
        assign_on(&mut custom, Action::Bold, &keys("Ctrl+KeyJ"), false, true);
        assert_eq!(linux("Ctrl+KeyB", Action::Italic, &custom), Ok(()));
        assert_eq!(
            linux("Ctrl+KeyJ", Action::Italic, &custom),
            Err(Refusal::Taken(Action::Bold))
        );
    }

    #[test]
    fn new_keys_leave_text_editing_and_window_closing_to_the_system() {
        let none = BTreeMap::new();
        let check = |spec, mac, linux| check_on(&keys(spec), Action::Search, &none, mac, linux);
        for (mac, linux) in [(false, false), (false, true), (true, false)] {
            for spec in [
                "Ctrl+Alt+KeyA",
                "Ctrl+Alt+Shift+KeyZ",
                "Ctrl+ArrowLeft",
                "Ctrl+Shift+ArrowRight",
                "Ctrl+ArrowUp",
                "Ctrl+ArrowDown",
                "Ctrl+Home",
                "Ctrl+Shift+End",
                "Ctrl+Backspace",
                "Ctrl+Delete",
                "Alt+F4",
            ] {
                assert_eq!(check(spec, mac, linux), Err(Refusal::System), "{spec}");
            }
            assert_eq!(check("Ctrl+Alt+Digit0", mac, linux), Ok(()));
        }
        for spec in ["Meta+ArrowLeft", "Meta+Shift+ArrowRight", "Alt+Backspace", "Alt+Delete"] {
            assert_eq!(check(spec, true, false), Err(Refusal::System), "{spec}");
        }
        assert_eq!(
            check_on(&keys("Alt+ArrowLeft"), Action::Back, &none, true, false),
            Ok(())
        );
        let custom = BTreeMap::from([(Action::Back.id().to_owned(), "F6".to_owned())]);
        assert_eq!(
            check_on(&keys("Alt+ArrowLeft"), Action::Search, &custom, true, false),
            Err(Refusal::System)
        );
    }

    #[test]
    fn saved_shortcuts_leave_alt_gr_characters_to_the_layout() {
        let ctrl_alt = [true, true, false, false];
        let letter = keys("Ctrl+Alt+KeyA");
        assert!(letter.matches_parts("a", "KeyA", ctrl_alt, false));
        assert!(!letter.matches_parts("ą", "KeyA", ctrl_alt, true));

        let digit = keys("Ctrl+Alt+Digit7");
        assert!(digit.matches_place_parts("{", "Digit7", ctrl_alt, false));
        assert!(!digit.matches_place_parts("{", "Digit7", ctrl_alt, true));
        assert!(!keys("Ctrl+Alt+BracketLeft").matches_parts("{", "Digit7", ctrl_alt, true));
    }

    #[test]
    fn standard_keys_come_back_only_when_free() {
        let mut custom = BTreeMap::new();
        assign_on(&mut custom, Action::Search, &keys("Ctrl+KeyJ"), false, true);
        assign_on(&mut custom, Action::Bold, &keys("Ctrl+KeyK"), false, true);
        assert_eq!(
            check_restore_on(Action::Search, &custom, false, true),
            Err(Refusal::Taken(Action::Bold))
        );
        assert_eq!(check_restore_on(Action::Bold, &custom, false, true), Ok(()));
        custom.remove(Action::Bold.id());
        assert_eq!(check_restore_on(Action::Search, &custom, false, true), Ok(()));
        // The other keys an action takes count too: Ctrl+Shift+U is "Add link" on Linux as well.
        assign_on(&mut custom, Action::Strike, &keys("Ctrl+Shift+KeyU"), false, true);
        assign_on(&mut custom, Action::Link, &keys("Ctrl+KeyL"), false, true);
        assert_eq!(
            check_restore_on(Action::Link, &custom, false, true),
            Err(Refusal::Taken(Action::Strike))
        );
        // One of them recorded brings all of them back, the taken one too.
        assert_eq!(
            check_on(&keys("Ctrl+Shift+KeyK"), Action::Link, &custom, false, true),
            Err(Refusal::Taken(Action::Strike))
        );
        custom.remove(Action::Strike.id());
        assert_eq!(
            check_on(&keys("Ctrl+Shift+KeyK"), Action::Link, &custom, false, true),
            Ok(())
        );
    }

    /// A letter goes by the letter the key types, in a non-Latin layout by its place; other keys
    /// by their place (#75).
    #[test]
    fn letters_follow_the_layout() {
        // QWERTY, and QWERTZ where the Z is on `KeyY`.
        assert_eq!(letter("z", "KeyZ"), Some('z'));
        assert_eq!(letter("z", "KeyY"), Some('z'));
        assert_eq!(letter("Z", "KeyY"), Some('z'));
        // Dvorak: the C is where QWERTY has I, the W where it has `,`.
        assert_eq!(letter("c", "KeyI"), Some('c'));
        assert_eq!(letter("w", "Comma"), Some('w'));
        // Russian: by the key's place.
        assert_eq!(letter("ш", "KeyI"), Some('i'));
        assert_eq!(letter("я", "KeyZ"), Some('z'));
        // Keys that type something else, and keys with no letter.
        assert_eq!(letter(";", "KeyZ"), None);
        assert_eq!(letter("Unidentified", "KeyQ"), Some('q'));
        assert_eq!(letter("б", "Comma"), None);
        assert_eq!(letter("Control", "ControlLeft"), None);
        assert_eq!(letter("1", "Digit1"), None);
    }

    /// On Dvorak Ctrl+C is not "Italic" (the C is where QWERTY has I) and Ctrl+X not "Bold" (#75).
    #[test]
    fn letter_shortcuts_go_by_the_letter() {
        let ctrl = [true, false, false, false];
        let bold = keys("Ctrl+KeyB");
        let italic = keys("Ctrl+KeyI");
        // Dvorak: C on `KeyI`, X on `KeyB`, I on `KeyG`, B on `KeyN`.
        assert!(!italic.matches_parts("c", "KeyI", ctrl, false));
        assert!(!bold.matches_parts("x", "KeyB", ctrl, false));
        assert!(italic.matches_parts("i", "KeyG", ctrl, false));
        assert!(bold.matches_parts("b", "KeyN", ctrl, false));
        // Russian: by the key's place.
        assert!(italic.matches_parts("ш", "KeyI", ctrl, false));
        assert!(!italic.matches_parts("i", "KeyI", [true, false, true, false], false));
        // A sign by the sign: on Dvorak `,` is where QWERTY has W, and the key there types W.
        assert!(!is_key("w", "Comma", "Comma"));
        assert!(is_key("w", "Comma", "KeyW"));
        assert!(is_key(",", "KeyW", "Comma"));
        assert!(!is_key(";", "KeyZ", "KeyZ"));
        // Other keys by their place: the Russian Б is where QWERTY has `,`.
        assert!(is_key("б", "Comma", "Comma"));
        assert!(is_key("F5", "F5", "F5"));
        // So on Dvorak Ctrl+W, saved for Search, leaves Preferences on Ctrl+, where `,` is.
        let none = BTreeMap::new();
        let preferences = keys_of(&none, Action::Preferences, false, true);
        assert!(!preferences.iter().any(|k| k.matches_parts("w", "Comma", ctrl, false)));
        assert!(preferences.iter().any(|k| k.matches_parts(",", "KeyW", ctrl, false)));
        let search = keys(&format!("Ctrl+{}", shortcut_code("w", "Comma")));
        assert_eq!(check_on(&search, Action::Search, &none, false, true), Ok(()));
    }

    /// A key of the user's set on a sign or a digit in one layout works in another (#81).
    #[test]
    fn own_keys_on_signs_and_digits_work_in_another_layout() {
        let ctrl = [true, false, false, false];
        let ctrl_shift = [true, false, true, false];
        // Shift+2 types `@` in English, saved by its place, and `"` in Russian: by its place, as a
        // fallback, while the saving of keys stays as it was.
        assert_eq!(shortcut_code("@", "Digit2"), "Digit2");
        assert_eq!(shortcut_code("\"", "Digit2"), "Quote");
        let two = keys("Ctrl+Shift+Digit2");
        assert!(!two.matches_parts("\"", "Digit2", ctrl_shift, false));
        assert!(two.matches_place_parts("\"", "Digit2", ctrl_shift, false));
        assert!(keys("Ctrl+Shift+Digit7").matches_place_parts("?", "Digit7", ctrl_shift, false));
        // `/` set in English is the key that types `.` in Russian: by its place, as a fallback.
        let slash = keys("Ctrl+Slash");
        assert!(!slash.matches_parts(".", "Slash", ctrl, false));
        assert!(slash.matches_place_parts(".", "Slash", ctrl, false));
        assert!(!slash.matches_place_parts(".", "Slash", ctrl_shift, false));
        // Never a key that types a Latin letter: Ctrl+Q set where QWERTY has it is not Ctrl+' on
        // Dvorak, nor Ctrl+, set on QWERTY the W of Dvorak's `,` place.
        assert!(!keys("Ctrl+KeyQ").matches_place_parts("'", "KeyQ", ctrl, false));
        assert!(!keys("Ctrl+Comma").matches_place_parts("w", "Comma", ctrl, false));
    }

    /// New keys are saved by the letter, so they are written as the key is labelled and cannot take
    /// copy or paste away in another layout.
    #[test]
    fn new_keys_are_saved_by_the_letter() {
        assert_eq!(shortcut_code("c", "KeyI"), "KeyC");
        assert_eq!(shortcut_code("w", "Comma"), "KeyW");
        assert_eq!(shortcut_code("ш", "KeyI"), "KeyI");
        assert_eq!(shortcut_code(",", "KeyW"), "Comma");
        assert_eq!(shortcut_code(";", "KeyZ"), "Semicolon");
        assert_eq!(shortcut_code("<", "Comma"), "Comma");
        // Dvorak Ctrl+Shift+, is not Ctrl+Shift+W.
        assert_eq!(shortcut_code("<", "KeyW"), "Comma");
        assert_eq!(shortcut_code("W", "Comma"), "KeyW");
        // The keypad keeps its keys, as they were saved before.
        assert_eq!(shortcut_code("/", "NumpadDivide"), "NumpadDivide");
        assert_eq!(shortcut_code("-", "NumpadSubtract"), "NumpadSubtract");
        assert_eq!(shortcut_code(",", "NumpadDecimal"), "NumpadDecimal");
        assert!(keys("Alt+NumpadDivide").matches_parts("/", "NumpadDivide", [false, true, false, false], false));
        assert_eq!(shortcut_code("б", "Comma"), "Comma");
        assert_eq!(shortcut_code("F5", "F5"), "F5");
        // German: ß is where QWERTY has `-`, and `-` where it has `/`: two keys, not one.
        assert_eq!(shortcut_code("ß", "Minus"), "Keyß");
        assert_eq!(shortcut_code("-", "Slash"), "Minus");
        let eszett = keys("Ctrl+Keyß");
        assert_eq!(eszett.written(false, true), "Ctrl+ß");
        assert_eq!(check_on(&eszett, Action::Search, &BTreeMap::new(), false, true), Ok(()));
        assert!(eszett.matches_parts("ß", "Minus", [true, false, false, false], false));
        assert!(!eszett.matches_parts("-", "Slash", [true, false, false, false], false));
        // Another layout of the same keyboard, and Caps Lock.
        assert!(eszett.matches_place_parts("-", "Minus", [true, false, false, false], false));
        assert!(!eszett.matches_place_parts("/", "Slash", [true, false, false, false], false));
        assert_eq!(shortcut_code("ẞ", "Minus"), "Keyß");
        // Option+S of a Mac.
        assert_eq!(shortcut_code("ß", "KeyS"), "KeyS");
        // Set with ß before, it is saved as `-`, and works by the place.
        assert!(keys("Alt+Minus").matches_place_parts("ß", "Minus", [false, true, false, false], false));
        // Saved and pressed the same way, they match again.
        let ctrl = [true, false, false, false];
        for (key, code) in [("w", "Comma"), (",", "KeyW"), ("c", "KeyI"), ("ш", "KeyI")] {
            let saved = keys(&format!("Ctrl+{}", shortcut_code(key, code)));
            assert!(saved.matches_parts(key, code, ctrl, false), "{key} {code}");
        }
        // Dvorak Ctrl+C is copy.
        let none = BTreeMap::new();
        let dvorak_copy = keys(&format!("Ctrl+{}", shortcut_code("c", "KeyI")));
        assert_eq!(
            check_on(&dvorak_copy, Action::Bold, &none, false, true),
            Err(Refusal::System)
        );
    }

    #[test]
    fn standard_keys_are_not_saved() {
        let mut custom = BTreeMap::new();
        assign_on(&mut custom, Action::Search, &keys("Ctrl+KeyJ"), false, true);
        assert_eq!(custom.get("search").map(String::as_str), Some("Ctrl+KeyJ"));
        assert_eq!(keys_of(&custom, Action::Search, false, true), [keys("Ctrl+KeyJ")]);
        assign_on(&mut custom, Action::Search, &keys("Ctrl+KeyK"), false, true);
        assert!(custom.is_empty());
        assign_on(&mut custom, Action::ZoomIn, &keys("Ctrl+Shift+Equal"), false, true);
        assert!(custom.is_empty());
        // Unreadable keys from another version count as the standard ones.
        custom.insert("bold".to_owned(), "Hyper+KeyB".to_owned());
        assert_eq!(keys_of(&custom, Action::Bold, false, true), [keys("Ctrl+KeyB")]);
    }
}
