//! A plugin's own page of Preferences: its switches and choices, and the chats it may read. The page
//! decides nothing: it calls the backend.

use leptos::ev;
use leptos::prelude::*;

use crate::bridge::{self, PluginInfo};
use crate::i18n::{plugin_version, tr};

use super::plugin_access::PluginAccess;
use super::plugins::{PluginFacts, act, has_chats, has_page, icon_of, plugin_icon};
use super::state::{Ctx, ctx};

/// What the page is made of, apart from what changes in place: a switch flipped does not make the
/// page anew, so it keeps the focus.
#[derive(Clone, PartialEq)]
struct Shape {
    name: String,
    version: String,
    description: String,
    icon: Option<(String, bool)>,
    settings: Vec<Setting>,
    chats: bool,
}

impl Shape {
    fn of(p: &PluginInfo) -> Self {
        Shape {
            name: p.name.clone(),
            version: p.version.clone(),
            description: p.description.clone(),
            icon: icon_of(p),
            settings: p
                .settings
                .iter()
                .map(|s| Setting {
                    id: s.id.clone(),
                    title: s.title.clone(),
                    description: s.description.clone(),
                    choices: s.choices.iter().map(|c| (c.id.clone(), c.title.clone())).collect(),
                })
                .collect(),
            chats: has_chats(p),
        }
    }
}

/// A setting of the plugin's own as the page shows it: a switch, or a choice of `choices` (ID, title).
#[derive(Clone, PartialEq)]
struct Setting {
    id: String,
    title: String,
    description: String,
    choices: Vec<(String, String)>,
}

/// What a part of the page works with.
#[derive(Clone, Copy)]
struct Page {
    c: Ctx,
    id: StoredValue<String>,
    info: Memo<Option<PluginInfo>>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
}

impl Page {
    fn id(self) -> String {
        self.id.get_value()
    }
}

/// The page of plugin `id`. A plugin that is gone or turned off shows that it is.
#[component]
pub(super) fn PrefPluginPage(id: String) -> impl IntoView {
    let c = ctx();
    if c.live {
        crate::ops::load_plugins(c);
    }
    let info = {
        let id = id.clone();
        Memo::new(move |_| c.plugins.with(|s| s.plugins.iter().find(|p| p.id == id).cloned()))
    };
    let page = Page {
        c,
        id: StoredValue::new(id),
        info,
        busy: RwSignal::new(false),
        error: RwSignal::new(None),
    };
    let shape = Memo::new(move |_| info.with(|p| p.as_ref().filter(|p| has_page(p)).map(Shape::of)));
    move || match shape.get() {
        None => view! { <p class="pref-hint flush">{tr().plugin_settings_gone}</p> }.into_any(),
        Some(shape) => whole(page, shape).into_any(),
    }
}

fn whole(page: Page, shape: Shape) -> impl IntoView {
    let switches = (!shape.settings.is_empty()).then(|| {
        let rows = shape
            .settings
            .into_iter()
            .map(|s| match s.choices.is_empty() {
                true => switch_row(page, s).into_any(),
                false => choice_row(page, s).into_any(),
            })
            .collect_view();
        view! {
            <h3 class="pref-h">{tr().plugin_switches}</h3>
            <p class="pref-hint flush">{tr().plugin_settings_hint}</p>
            {rows}
        }
    });
    view! {
        <div class="plugin-head">
            <span class="plugin-face">{plugin_icon(shape.icon.as_ref(), 32)}</span>
            <div class="plugin-title">
                <span class="plugin-name">{shape.name}</span>
                <span class="plugin-about">
                    <span class="plugin-version">{plugin_version(&shape.version)}</span>
                    <PluginFacts info=page.info/>
                </span>
            </div>
        </div>
        // Whole here: its card shows two lines of it.
        {(!shape.description.is_empty()).then(|| view! { <p class="plugin-page-desc">{shape.description}</p> })}
        {move || page.error.get().map(|e| view! { <p class="pref-error">{e}</p> })}
        {switches}
        {shape.chats.then(|| view! { <PluginAccess id=page.id() info=page.info busy=page.busy error=page.error/> })}
    }
}

/// A switch of the plugin's own.
fn switch_row(page: Page, s: Setting) -> impl IntoView {
    let Setting {
        id: setting,
        title,
        description,
        ..
    } = s;
    let of = setting.clone();
    let on = Memo::new(move |_| {
        page.info.with(|p| {
            p.as_ref()
                .is_some_and(|p| p.settings.iter().any(|s| s.id == of && s.on))
        })
    });
    let toggle = move |e: ev::Event| {
        let was = on.get_untracked();
        // The box follows the backend, and keeps its focus: it is not disabled meanwhile.
        event_target::<web_sys::HtmlInputElement>(&e).set_checked(was);
        let (id, setting) = (page.id(), setting.clone());
        act(
            page.c,
            page.busy,
            page.error,
            async move { bridge::set_plugin_setting(&id, &setting, !was).await },
            |_| {},
        );
    };
    view! {
        <label class="pref-check">
            <input type="checkbox" prop:checked=on on:change=toggle/>
            <span>{title}</span>
        </label>
        {(!description.is_empty()).then(|| view! { <p class="pref-hint">{description}</p> })}
    }
}

/// A choice of the plugin's own: its title, and its values to pick one of.
fn choice_row(page: Page, s: Setting) -> impl IntoView {
    let Setting {
        id: setting,
        title,
        description,
        choices,
    } = s;
    let of = setting.clone();
    let chosen = Memo::new(move |_| {
        page.info.with(|p| {
            p.as_ref()
                .and_then(|p| p.settings.iter().find(|s| s.id == of))
                .and_then(|s| s.chosen.clone())
        })
    });
    let pick = move |e: ev::Event| {
        let choice = event_target_value(&e);
        // The list follows the backend: back to what it has until that answers, and keeps its focus.
        if let Some(was) = chosen.get_untracked() {
            event_target::<web_sys::HtmlSelectElement>(&e).set_value(&was);
        }
        let (id, setting) = (page.id(), setting.clone());
        act(
            page.c,
            page.busy,
            page.error,
            async move { bridge::set_plugin_choice(&id, &setting, &choice).await },
            |_| {},
        );
    };
    let options = choices
        .into_iter()
        .map(|(id, title)| {
            let value = id.clone();
            view! { <option value=value prop:selected=move || chosen.get().as_deref() == Some(id.as_str())>{title}</option> }
        })
        .collect_view();
    view! {
        <label class="pref-choice">
            <span>{title}</span>
            <select class="pref-select" on:change=pick>{options}</select>
        </label>
        {(!description.is_empty()).then(|| view! { <p class="pref-hint flush">{description}</p> })}
    }
}
