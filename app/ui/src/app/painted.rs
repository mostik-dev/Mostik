//! What the plugins draw as it is on the page: the colours of the theme are read from it, a look and a backdrop are set to
//! them, and their styles are put in it. All of these are written by Mostik, of numbers and of colours.

use std::cell::RefCell;

use leptos::prelude::*;
use wasm_bindgen::{JsCast, JsValue};

use super::state::Ctx;
use super::{backdrop, look};
use crate::bridge::look::paint::{self, Color, Ground, Rgb};
use crate::bridge::scene::{Inks, Theme};

/// The style sheets of the page made here. Its policy allows no style in its text.
#[derive(Clone, Copy)]
pub(super) enum Sheet {
    /// [`look::sheet`]
    Look,
    /// [`backdrop::Played`]
    Scene,
}

thread_local! {
    /// The sheets, and what each has now.
    static SHEETS: [RefCell<Option<(web_sys::CssStyleSheet, String)>>; 2] = const { [RefCell::new(None), RefCell::new(None)] };
    /// The variables set on the page.
    static VARS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Whether the page can have a sheet made here. Asked of a page that may have one already: it stays as it is.
pub(super) fn can_adopt() -> bool {
    let all = js_sys::Reflect::get(&document(), &"adoptedStyleSheets".into());
    all.is_ok_and(|all| !all.is_undefined()) && web_sys::CssStyleSheet::new().is_ok()
}

/// Makes `css` all there is in `sheet`. An error where the page can have none.
pub(super) fn adopt(sheet: Sheet, css: &str) -> Result<(), JsValue> {
    SHEETS.with(|all| {
        let mut sheet = all[sheet as usize].borrow_mut();
        if sheet.as_ref().is_some_and(|(_, now)| now == css) {
            return Ok(());
        }
        if sheet.is_none() {
            let doc = document();
            let all = js_sys::Reflect::get(&doc, &"adoptedStyleSheets".into())?;
            if all.is_undefined() {
                return Err(all);
            }
            let all = js_sys::Array::from(&all);
            let new = web_sys::CssStyleSheet::new()?;
            all.push(&new);
            js_sys::Reflect::set(&doc, &"adoptedStyleSheets".into(), &all)?;
            *sheet = Some((new, String::new()));
        }
        if let Some((s, now)) = &mut *sheet {
            s.replace_sync(css)?;
            css.clone_into(now);
        }
        Ok(())
    })
}

/// What each thing came to, worked out once: what a plugin draws has the same few colours all over.
pub(super) struct Known<K, V>(Vec<(K, V)>);

impl<K, V> Default for Known<K, V> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<K: PartialEq, V: Clone> Known<K, V> {
    /// What `of` came to, by `work` if it was not met before.
    pub fn get(&mut self, of: K, work: impl FnOnce(&K) -> V) -> V {
        if let Some((_, v)) = self.0.iter().find(|(o, _)| *o == of) {
            return v.clone();
        }
        let v = work(&of);
        self.0.push((of, v.clone()));
        v
    }

    pub fn all(&self) -> impl Iterator<Item = &V> {
        self.0.iter().map(|(_, v)| v)
    }
}

/// The picture of ground `g`, as the styles have it.
pub(super) fn gradient(g: &Ground) -> String {
    let list: Vec<String> = g.colors.iter().map(|c| paint::hex(c.0)).collect();
    match list.as_slice() {
        [one] => format!("linear-gradient({one}, {one})"),
        _ => format!("linear-gradient({}deg, {})", g.angle, list.join(", ")),
    }
}

/// Paints the page as the user turns a look or a backdrop on or off, and as they change the theme. What a plugin answers
/// is painted as it comes (see [`super::asked`]).
pub(super) fn paint_as_it_changes(c: Ctx) {
    // The mode picked too: "as in the system" and the mode it has now are told apart, as the system changes it.
    let by = Memo::new(move |_| {
        c.settings.with(|s| {
            (
                s.theme.clone(),
                s.color_mode,
                s.dark(),
                s.look.is_some() || s.backdrop.is_some(),
            )
        })
    });
    Effect::new(move |_| {
        // Read, not only tracked: a memo nobody has read follows nothing yet.
        by.with(|_| ());
        paint_soon(c);
    });
}

/// Paints the page once the theme is on it.
pub(super) fn paint_soon(c: Ctx) {
    request_animation_frame(move || paint(c));
}

/// Paints the look and the backdrop there are in the theme there is.
pub(super) fn paint(c: Ctx) {
    let Some(root) = document().document_element() else {
        return;
    };
    let style = root.unchecked_ref::<web_sys::HtmlElement>().style();
    let wanted = c.settings.with_untracked(|s| s.look.is_some() || s.backdrop.is_some());
    let theme = wanted.then(read_theme).flatten();
    if c.theme.with_untracked(|t| *t != theme) {
        c.theme.set(theme.clone());
    }
    let scene = c.backdrop.with_untracked(|b| b.now.as_ref().map(|b| b.scene.clone()));
    let scene = theme
        .as_ref()
        .zip(scene)
        .map(|(t, scene)| backdrop::toned(&scene, t, backdrop::stands(c)));
    for name in VARS.take() {
        let _ = style.remove_property(&name);
    }
    let _ = root.class_list().toggle_with_force("on-backdrop", scene.is_some());
    let (vars, behind) = scene.map(|s| (s.vars, s.under)).unwrap_or_default();
    for (name, value) in &vars {
        let _ = style.set_property(name, value);
    }
    VARS.set(vars.into_iter().map(|(name, _)| name).collect());
    let css = c
        .look
        .with_untracked(|l| Some(look::sheet(l.now.as_ref()?, theme.as_ref()?, &behind)));
    // That there can be one is seen before a look is asked for.
    let _ = adopt(Sheet::Look, &css.unwrap_or_default());
}

/// The colours of the theme on the page now: each read as the colour of a hidden element.
fn read_theme() -> Option<Theme> {
    let doc = document();
    let body = doc.body()?;
    let probe: web_sys::HtmlElement = doc.create_element("span").ok()?.dyn_into().ok()?;
    let _ = probe.class_list().add_1("sr-only");
    body.append_child(&probe).ok()?;
    let read = |var: &str| -> Option<Color> {
        probe.style().set_property("color", &format!("var({var})")).ok()?;
        let color = window()
            .get_computed_style(&probe)
            .ok()??
            .get_property_value("color")
            .ok()?;
        rgb_of(&color).map(Color)
    };
    let dark = doc.document_element()?.get_attribute("data-mode").as_deref() != Some("light");
    // On a look and a backdrop the links and what was not sent are in the colours of a ground: see `.laid` and
    // `.on-backdrop` in the styles.
    let theme = (|| {
        let (ground, main) = (read("--bg")?, read("--sidebar-selected")?);
        Some(Theme {
            dark,
            ground,
            surface: read("--fill-surface")?,
            // In the light mode it is the colour of the selected chat washed out.
            accent: if dark {
                read("--fill-accent")?
            } else {
                ground.mix(main, 0.17)
            },
            main,
            side: read("--sidebar-top")?,
            border: read("--border")?,
            inks: Inks {
                text: read("--text")?,
                strong: read("--text-strong")?,
                muted: read("--text-muted")?,
                link: read("--fill-link")?,
                code: read("--code-text")?,
                fail: read("--fill-fail")?,
            },
        })
    })();
    probe.remove();
    theme
}

/// `rgb(r, g, b)` as the page writes a colour; one that is not quite opaque is not taken.
fn rgb_of(css: &str) -> Option<Rgb> {
    let inner = css.trim().strip_prefix("rgb(")?.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    let [r, g, b] = parts.as_slice() else { return None };
    Some([r.parse().ok()?, g.parse().ok()?, b.parse().ok()?])
}
