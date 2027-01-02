//! "Preferences" modelled on Slack's Preferences, with the "Add custom emoji" dialog.

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::i18n::{Lang, tr};
use crate::icons::{I, Icon};
use crate::keys::{self, Action};
use crate::modal::Modal;
use crate::settings::{
    ColorMode, NotifyMode, OWN_THEMES, Settings, SidebarFilter, SidebarSort, THEMES, Titlebar, TrayIcon, on_mac,
};
use crate::{bridge, ops};

use super::info_sign::OpenSign;
use super::org::current_org;
use super::plugin_page::PrefPluginPage;
use super::plugins::{PrefPlugins, has_page, icon_of};
use super::state::{Ctx, ctx};
use super::titlebar::restart_note;

#[derive(Clone, Copy, PartialEq)]
pub enum PrefTab {
    Notifications,
    Appearance,
    Messages,
    Language,
    MarkRead,
    Home,
    Accessibility,
    Advanced,
    Updates,
    Emoji,
    Plugins,
    /// A plugin's own page (which plugin: the dialog's `plugin_tab`).
    PluginPage,
}

/// "Preferences" modelled on Slack's Preferences (only what applies to Telemost).
#[component]
pub(super) fn PreferencesDialog() -> impl IntoView {
    let c = ctx();
    // Opened by Ctrl+, while writing, the message field would keep the keys behind the dialog,
    // and Enter would send. The caret goes too: text can still be put where it stays.
    if let Some(field) = document()
        .active_element()
        .and_then(|el| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(el).ok())
    {
        let _ = field.blur();
    }
    if let Ok(Some(selection)) = window().get_selection() {
        let _ = selection.remove_all_ranges();
    }
    let tab = c.pref_tab;
    // Which plugin's page is open; a dialog opened again starts from "Plugins".
    let plugin_tab: RwSignal<Option<String>> = RwSignal::new(None);
    if tab.get_untracked() == PrefTab::PluginPage {
        tab.set(PrefTab::Plugins);
    }
    provide_context(OpenSign::new());
    let open_plugin = Callback::new(move |id: String| {
        plugin_tab.set(Some(id));
        tab.set(PrefTab::PluginPage);
    });
    if let Some(id) = c.hinted.get_untracked() {
        open_plugin.run(id);
    }
    // Once: its page may be gone by then.
    on_cleanup(move || {
        c.hinted.try_set(None);
    });
    // A page for each plugin that has one, under "Plugins".
    let plugin_tabs = Memo::new(move |_| {
        c.plugins.with(|s| {
            if s.safe_mode {
                return vec![];
            }
            s.plugins
                .iter()
                .filter(|p| has_page(p))
                .map(|p| (p.id.clone(), p.name.clone(), icon_of(p)))
                .collect::<Vec<_>>()
        })
    });
    let tabs = [
        (PrefTab::Notifications, I::Bell, tr().p_notifications),
        (PrefTab::Appearance, I::Star, tr().p_appearance),
        (PrefTab::Messages, I::Chat, tr().p_messages_media),
        (PrefTab::Language, I::Globe, tr().p_language_region),
        (PrefTab::Home, I::Home, tr().p_home),
        (PrefTab::MarkRead, I::Check, tr().p_mark_as_read),
        (PrefTab::Accessibility, I::Users, tr().p_accessibility),
        (PrefTab::Advanced, I::Kebab, tr().p_advanced),
        (PrefTab::Emoji, I::Smile, tr().custom_emoji),
        (PrefTab::Plugins, I::Puzzle, tr().p_plugins),
    ];
    let tail = [(PrefTab::Updates, I::Download, tr().p_updates)];
    let nav_button = move |(id, icon, label): (PrefTab, I, &'static str)| {
        view! {
            <button class:active=move || tab.get() == id on:click=move |_| tab.set(id)>
                <Icon icon=icon size=16/><span>{label}</span>
            </button>
        }
    };
    view! {
        <Modal class="prefs" on_close=Callback::new(move |_| c.prefs.set(false))>
            <header>
                <h2>{tr().preferences}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| c.prefs.set(false)>
                    <Icon icon=I::X/>
                </button>
            </header>
            <div class="prefs-body">
                <nav class="prefs-nav">
                    {tabs.into_iter().map(nav_button).collect_view()}
                    <For each=move || plugin_tabs.get() key=|t| t.clone() children=move |(id, name, icon)| {
                        let active = {
                            let id = id.clone();
                            move || tab.get() == PrefTab::PluginPage && plugin_tab.with(|t| t.as_ref() == Some(&id))
                        };
                        view! {
                            // The plugin's own name, under "Plugins" and with its mark: not one of Mostik's sections.
                            <button class="plugin-tab" class:active=active title=name.clone() on:click=move |_| open_plugin.run(id.clone())>
                                {super::plugins::plugin_icon(icon.as_ref(), 16)}<span>{name.clone()}</span>
                            </button>
                        }
                    }/>
                    {tail.into_iter().map(nav_button).collect_view()}
                </nav>
                <section class="prefs-section">
                    {move || match tab.get() {
                        PrefTab::Notifications => view! { <PrefNotifications/> }.into_any(),
                        PrefTab::Appearance => view! { <PrefAppearance/> }.into_any(),
                        PrefTab::Messages => view! { <PrefMessages/> }.into_any(),
                        PrefTab::Language => view! { <PrefLanguage/> }.into_any(),
                        PrefTab::Home => view! { <PrefHome/> }.into_any(),
                        PrefTab::MarkRead => view! { <PrefMarkRead/> }.into_any(),
                        PrefTab::Accessibility => view! { <PrefAccessibility/> }.into_any(),
                        PrefTab::Advanced => view! { <PrefAdvanced/> }.into_any(),
                        PrefTab::Updates => view! { <PrefUpdates/> }.into_any(),
                        PrefTab::Emoji => view! { <PrefEmoji/> }.into_any(),
                        PrefTab::Plugins => view! { <PrefPlugins open=open_plugin/> }.into_any(),
                        PrefTab::PluginPage => match plugin_tab.get() {
                            Some(id) => view! { <PrefPluginPage id/> }.into_any(),
                            None => view! { <PrefPlugins open=open_plugin/> }.into_any(),
                        },
                    }}
                </section>
            </div>
        </Modal>
    }
}

/// Radio button bound to a preferences field.
fn radio<T: PartialEq + Copy + Send + Sync + 'static>(
    c: Ctx,
    name: &'static str,
    label: impl Into<String>,
    value: T,
    get: fn(&Settings) -> T,
    set: fn(&mut Settings, T),
) -> impl IntoView {
    view! {
        <label class="pref-radio">
            <input type="radio" name=name prop:checked=move || c.settings.with(|s| get(s) == value)
                on:change=move |_| c.settings.update(|s| set(s, value))/>
            <span>{label.into()}</span>
        </label>
    }
}

fn checkbox(c: Ctx, label: &'static str, get: fn(&Settings) -> bool, set: fn(&mut Settings, bool)) -> impl IntoView {
    view! {
        <label class="pref-check">
            <input type="checkbox" prop:checked=move || c.settings.with(get)
                on:change=move |e| { let v = event_target_checked(&e); c.settings.update(|s| set(s, v)) }/>
            <span>{label}</span>
        </label>
    }
}

#[component]
fn PrefNotifications() -> impl IntoView {
    let c = ctx();
    // The system hides the example in its "Do not disturb" without a word: the page says so for it.
    let sent = RwSignal::new(false);
    let waiting = StoredValue::new(None::<TimeoutHandle>);
    // A sound is heard as it will be, with a notification.
    let choose = move |id: String| {
        c.settings.update(|s| s.sound.clone_from(&id));
        sent.set(false);
        // The arrow keys pass other sounds on the way to the one wanted, and may come back to it.
        if let Some(earlier) = waiting.try_update_value(Option::take).flatten() {
            earlier.clear();
        }
        if !c.live {
            return;
        }
        let example = move || {
            spawn_local(async move {
                match bridge::test_notification(&id).await {
                    Ok(()) => _ = sent.try_set(true),
                    Err(e) => c.error.set(Some(e)),
                }
            });
        };
        waiting.set_value(set_timeout_with_handle(example, std::time::Duration::from_millis(300)).ok());
    };
    let n = |s: &Settings| s.notify;
    let set_n = |s: &mut Settings, v| s.notify = v;
    view! {
        <h3>{tr().p_notify_about}</h3>
        {radio(c, "notify", tr().p_notify_all, NotifyMode::All, n, set_n)}
        {radio(c, "notify", tr().p_notify_direct, NotifyMode::DirectAndMentions, n, set_n)}
        {radio(c, "notify", tr().p_notify_nothing, NotifyMode::Nothing, n, set_n)}
        <div class="pref-gap"></div>
        {checkbox(c, tr().p_notify_preview, |s| s.notify_preview, |s, v| s.notify_preview = v)}
        <h3 class="pref-h">{tr().p_sound}</h3>
        <select class="pref-select" on:change=move |e| choose(event_target_value(&e))>
            {mostik_core::NOTIFICATION_SOUNDS.into_iter().map(|id| view! {
                <option value=id selected=move || c.settings.with(|s| s.sound == id)>{tr().sound_name(id)}</option>
            }).collect_view()}
        </select>
        <p class="pref-hint">{tr().p_notify_explain}</p>
        {move || sent.get().then(|| view! { <p class="pref-hint" role="status">{tr().p_example_sent}</p> })}
        <h3 class="pref-h">{tr().p_status_schedule}</h3>
        <PrefStatusSchedule/>
    }
}

/// "HH:MM" for an `<input type="time">` from minutes since midnight.
fn clock_value(minute: u16) -> String {
    let minute = minute % 1440;
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// Minutes since midnight from an `<input type="time">` value.
fn parse_clock(value: &str) -> Option<u16> {
    let (h, m) = value.split_once(':')?;
    let h: u16 = h.parse().ok()?;
    let m: u16 = m.parse().ok()?;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Automatic status: when it turns on, when it clears, on which weekdays and what it says.
#[component]
fn PrefStatusSchedule() -> impl IntoView {
    let c = ctx();
    let on = move |e: ev::Event| {
        let enabled = event_target_checked(&e);
        c.settings.update(|s| {
            if enabled && s.status_schedule.emoji.is_empty() && s.status_schedule.text.is_empty() {
                s.status_schedule.emoji = "🌙".into();
                s.status_schedule.text = tr().p_schedule_default.into();
            }
            s.status_schedule.enabled = enabled;
        });
    };
    let set_start = move |e: ev::Event| {
        if let Some(minute) = parse_clock(&event_target_value(&e)) {
            c.settings.update(|s| s.status_schedule.start_minute = minute);
        }
    };
    let set_end = move |e: ev::Event| {
        if let Some(minute) = parse_clock(&event_target_value(&e)) {
            c.settings.update(|s| s.status_schedule.end_minute = minute);
        }
    };
    let set_emoji = move |e: ev::Event| {
        let value = event_target_value(&e);
        c.settings.update(|s| s.status_schedule.emoji = value);
    };
    let set_text = move |e: ev::Event| {
        let value = event_target_value(&e);
        c.settings.update(|s| s.status_schedule.text = value);
    };
    let set_dnd = move |e: ev::Event| {
        let on = event_target_checked(&e);
        c.settings.update(|s| s.status_schedule.dnd = on);
    };
    view! {
        <label class="pref-check">
            <input type="checkbox" prop:checked=move || c.settings.with(|s| s.status_schedule.enabled)
                on:change=on/>
            <span>{tr().p_schedule_enable}</span>
        </label>
        <Show when=move || c.settings.with(|s| s.status_schedule.enabled)>
            <div class="pref-schedule">
                <div class="pref-schedule-times">
                    <label>
                        <span>{tr().p_schedule_start}</span>
                        <input class="pref-select" type="time"
                            prop:value=move || clock_value(c.settings.with(|s| s.status_schedule.start_minute))
                            on:change=set_start/>
                    </label>
                    <label>
                        <span>{tr().p_schedule_end}</span>
                        <input class="pref-select" type="time"
                            prop:value=move || clock_value(c.settings.with(|s| s.status_schedule.end_minute))
                            on:change=set_end/>
                    </label>
                </div>
                <div class="pref-schedule-label">{tr().p_schedule_days}</div>
                <div class="pref-schedule-days">
                    {tr().weekdays_short.into_iter().enumerate().map(|(i, day)| {
                        let bit = 1u8 << i;
                        view! {
                            <label class="pref-day">
                                <input type="checkbox"
                                    prop:checked=move || c.settings.with(|s| s.status_schedule.days & bit != 0)
                                    on:change=move |e| {
                                        let on = event_target_checked(&e);
                                        c.settings.update(|s| {
                                            if on {
                                                s.status_schedule.days |= bit;
                                            } else {
                                                s.status_schedule.days &= !bit;
                                            }
                                        });
                                    }/>
                                <span>{day}</span>
                            </label>
                        }
                    }).collect_view()}
                </div>
                <div class="pref-schedule-label">{tr().p_schedule_status}</div>
                <div class="pref-schedule-status">
                    <input class="text-input pref-schedule-emoji" type="text" maxlength="16"
                        aria-label=tr().p_schedule_emoji
                        prop:value=move || c.settings.with(|s| s.status_schedule.emoji.clone())
                        on:change=set_emoji/>
                    <input class="text-input" type="text" maxlength="100"
                        placeholder=tr().p_schedule_placeholder
                        prop:value=move || c.settings.with(|s| s.status_schedule.text.clone())
                        on:change=set_text/>
                </div>
                <label class="pref-check">
                    <input type="checkbox" prop:checked=move || c.settings.with(|s| s.status_schedule.dnd)
                        on:change=set_dnd/>
                    <span>{tr().p_schedule_dnd}</span>
                </label>
                {move || (c.settings.with(|s| s.status_schedule.days & 0x7f) == 0).then(|| view! {
                    <p class="pref-hint flush">{tr().p_schedule_no_days}</p>
                })}
                <p class="pref-hint flush">{tr().p_schedule_hint}</p>
            </div>
        </Show>
    }
}

#[component]
fn PrefAppearance() -> impl IntoView {
    let c = ctx();
    let m = |s: &Settings| s.color_mode;
    let set_m = |s: &mut Settings, v| s.color_mode = v;
    view! {
        <h3>{tr().p_color_mode}</h3>
        <div class="pref-row">
            {radio(c, "mode", tr().p_mode_light, ColorMode::Light, m, set_m)}
            {radio(c, "mode", tr().p_mode_dark, ColorMode::Dark, m, set_m)}
            {radio(c, "mode", tr().p_mode_system, ColorMode::System, m, set_m)}
        </div>
        <h3 class="pref-h">{tr().p_themes}</h3>
        <div class="theme-group">{tr().themes_own}</div>
        {theme_buttons(c, 0..OWN_THEMES)}
        <div class="theme-group">{tr().themes_classic}</div>
        {theme_buttons(c, OWN_THEMES..THEMES.len())}
        // The tray icon does not follow the mode or the theme: the panel's colour is the
        // system's. macOS has no choice: the menu bar colours the white icon for itself.
        {(!on_mac()).then(|| view! {
            <h3 class="pref-h">{tr().p_tray}</h3>
            <div class="themes">
                {TrayIcon::ALL.into_iter().enumerate().map(|(i, icon)| view! {
                    <button class=move || if c.settings.with(|s| s.tray_icon == icon) { "theme selected" } else { "theme" }
                        on:click=move |_| c.settings.update(|s| s.tray_icon = icon)>
                        <img class="tray-preview" class:white={icon == TrayIcon::White} src=icon.preview() alt=""/>
                        <span>{tr().tray_icon_names[i]}</span>
                    </button>
                }).collect_view()}
            </div>
            {checkbox(c, tr().p_close_to_tray, |s| s.close_to_tray, |s, v| s.close_to_tray = v)}
        })}
        {c.live.then(|| view! {
            <h3 class="pref-h">{tr().p_titlebar}</h3>
            <div class="pref-row">
                {radio(c, "titlebar", tr().titlebar_system, Titlebar::System, |s| s.titlebar, |s, v| s.titlebar = v)}
                {radio(c, "titlebar", tr().titlebar_custom, Titlebar::Custom, |s| s.titlebar, |s, v| s.titlebar = v)}
            </div>
            <Show when=move || c.frame_unsaved.get() || restart_note(c.window_frame.get(), c.settings.with(|s| s.titlebar))>
                <p class="pref-hint">
                    {move || if c.frame_unsaved.get() { tr().titlebar_unsaved } else { tr().titlebar_restart }}
                </p>
            </Show>
        })}
    }
}

/// How plugin `plugin` draws the messages, in its own section: on or off. One such look is on at a time.
#[component]
pub(super) fn PrefLook(plugin: String) -> impl IntoView {
    let c = ctx();
    drawn_by(Drawn {
        plugin,
        has: |p| p.look,
        pick: |s| &mut s.look,
        now: Signal::derive(move || c.look.with(|l| (l.now.is_some(), l.failed.clone()))),
        title: tr().p_look,
        on: tr().p_look_on,
        hint: tr().p_look_hint,
        other: tr().p_look_other,
        failed: tr().p_look_failed,
        kept: tr().p_look_kept,
    })
}

/// The backdrop of plugin `plugin`, in its own section: on or off. One is on at a time.
#[component]
pub(super) fn PrefBackdrop(plugin: String) -> impl IntoView {
    let c = ctx();
    drawn_by(Drawn {
        plugin,
        has: |p| p.backdrop,
        pick: |s| &mut s.backdrop,
        now: Signal::derive(move || c.backdrop.with(|b| (b.now.is_some(), b.failed.clone()))),
        title: tr().p_backdrop,
        on: tr().p_backdrop_on,
        hint: tr().p_backdrop_hint,
        other: tr().p_backdrop_other,
        failed: tr().p_backdrop_failed,
        kept: tr().p_backdrop_kept,
    })
}

/// A thing a plugin draws in the chats.
struct Drawn {
    plugin: String,
    has: fn(&bridge::PluginInfo) -> bool,
    /// The plugin that draws it now, in the settings.
    pick: fn(&mut Settings) -> &mut Option<String>,
    /// Whether it is on the page, and why there is none, or no newer one.
    now: Signal<(bool, Option<String>)>,
    title: &'static str,
    on: &'static str,
    hint: &'static str,
    /// Another plugin's is on now, `{plugin}`.
    other: &'static str,
    /// Why there is none, `{}`; and the same with the one before still there.
    failed: &'static str,
    kept: &'static str,
}

fn drawn_by(d: Drawn) -> impl IntoView {
    let c = ctx();
    let (has, pick) = (d.has, d.pick);
    let mine = StoredValue::new(d.plugin);
    let offered = Memo::new(move |_| {
        c.plugins
            .with(|s| s.plugins.iter().any(|p| has(p) && mine.with_value(|m| p.id == *m)))
    });
    let picked = Memo::new(move |_| pick(&mut c.settings.get()).take());
    let on = Memo::new(move |_| picked.with(|id| mine.with_value(|m| id.as_ref() == Some(m))));
    let other = move || {
        let id = picked.get().filter(|_| !on.get())?;
        let of = |p: &bridge::PluginsState| Some(p.plugins.iter().find(|p| p.id == id && has(p))?.name.clone());
        let name = c.plugins.with(of)?;
        Some(view! { <p class="pref-hint">{d.other.replace("{plugin}", &name)}</p> })
    };
    let failed = move || {
        let (there, why) = d.now.get();
        let text = if there { d.kept } else { d.failed };
        let why = why.filter(|_| on.get())?;
        Some(view! { <p class="pref-error">{text.replace("{}", &why)}</p> })
    };
    move || {
        offered.get().then(|| {
            view! {
                <h3 class="pref-h">{d.title}</h3>
                <label class="pref-check">
                    <input type="checkbox" prop:checked=move || on.get()
                        on:change=move |e| {
                            let id = event_target_checked(&e).then(|| mine.get_value());
                            c.settings.update(|s| *pick(s) = id);
                        }/>
                    <span>{d.on}</span>
                </label>
                {other}
                {failed}
                <p class="pref-hint">{d.hint}</p>
            }
        })
    }
}

/// Buttons of the themes `range` of [`THEMES`]: a swatch and the name.
fn theme_buttons(c: Ctx, range: std::ops::Range<usize>) -> impl IntoView {
    view! {
        <div class="themes">
            {range.map(|i| {
                let id = THEMES[i];
                view! {
                    <button class=move || if c.settings.with(|s| s.theme == id) { "theme selected" } else { "theme" }
                        on:click=move |_| c.settings.update(|s| s.theme = id.to_owned())>
                        <span class="swatch" data-theme=id></span>
                        <span>{tr().theme_names[i]}</span>
                    </button>
                }
            }).collect_view()}
        </div>
    }
}

#[component]
fn PrefMessages() -> impl IntoView {
    let c = ctx();
    view! {
        <h3>{tr().p_messages_media}</h3>
        {checkbox(c, tr().p_inline_media, |s| s.inline_media, |s, v| s.inline_media = v)}
        <p class="pref-hint">{tr().p_inline_media_hint}</p>
        {checkbox(c, tr().p_sticker_suggestions, |s| s.sticker_suggestions, |s, v| s.sticker_suggestions = v)}
        <p class="pref-hint">{tr().p_sticker_suggestions_hint}</p>
        <h3 class="pref-h">{tr().p_clock}</h3>
        {checkbox(c, tr().p_clock24, |s| s.clock24, |s, v| s.clock24 = v)}
    }
}

/// "Accessibility": UI zoom, like the Accessibility → Zoom section in Slack.
#[component]
fn PrefAccessibility() -> impl IntoView {
    let c = ctx();
    view! {
        <h3>{tr().p_zoom}</h3>
        <select class="pref-select" on:change=move |e| {
            if let Ok(z) = event_target_value(&e).parse::<u32>() {
                c.settings.update(|s| s.zoom = z);
            }
        }>
            {crate::settings::ZOOM_LEVELS.into_iter().map(|z| view! {
                <option value=z.to_string() selected=move || c.settings.with(|s| s.zoom == z)>{format!("{z}%")}</option>
            }).collect_view()}
        </select>
        <p class="pref-hint">{move || c.settings.with(|s| {
            let key = |action| keys::shown(&s.shortcuts, action);
            tr().zoom_hint(&key(Action::ZoomIn), &key(Action::ZoomOut), &key(Action::ZoomReset))
        })}</p>
    }
}

#[component]
fn PrefLanguage() -> impl IntoView {
    let c = ctx();
    view! {
        <h3>{tr().p_language}</h3>
        <select class="pref-select" on:change=move |e| {
            let lang = if event_target_value(&e) == "en" { Lang::En } else { Lang::Ru };
            c.settings.update(|s| s.lang = lang);
        }>
            <option value="ru" selected=move || c.settings.with(|s| s.lang == Lang::Ru)>"Русский"</option>
            <option value="en" selected=move || c.settings.with(|s| s.lang == Lang::En)>"English"</option>
        </select>
        <p class="pref-hint">{tr().p_language_hint}</p>
        // The calendar of "Jump to a date": Monday unless chosen otherwise, whatever the language.
        <h3 class="pref-h">{tr().p_week_start}</h3>
        <select class="pref-select" on:change=move |e| {
            let sunday = event_target_value(&e) == "sunday";
            c.settings.update(|s| s.week_from_sunday = sunday);
        }>
            <option value="monday" selected=move || c.settings.with(|s| !s.week_from_sunday)>{tr().p_monday}</option>
            <option value="sunday" selected=move || c.settings.with(|s| s.week_from_sunday)>{tr().p_sunday}</option>
        </select>
        // As in Slack's "Language & region".
        <h3 class="pref-h">{tr().p_spelling}</h3>
        {checkbox(c, tr().p_spell_check, |s| s.spell_check, |s, v| s.spell_check = v)}
        <p class="pref-hint">{tr().p_spell_check_hint}</p>
    }
}

/// "Home", like Preferences → Home in Slack: filter, sorting and muted conversations.
#[component]
fn PrefHome() -> impl IntoView {
    let c = ctx();
    let gf = |s: &Settings| s.sidebar_filter;
    let sf = |s: &mut Settings, v| s.sidebar_filter = v;
    let gs = |s: &Settings| s.sidebar_sort;
    let ss = |s: &mut Settings, v| s.sidebar_sort = v;
    view! {
        <h3>{tr().filter_by}</h3>
        {SidebarFilter::ALL.into_iter().map(|f| view! {
            {radio(c, "sb-filter", tr().sidebar_filter(f), f, gf, sf)}
            {(f == SidebarFilter::Active).then(|| view! { <p class="pref-hint">{tr().p_active_hint}</p> })}
        }).collect_view()}
        <h3 class="pref-h">{tr().sort_by}</h3>
        {SidebarSort::ALL.into_iter().map(|o| radio(c, "sb-sort", tr().sidebar_sort(o), o, gs, ss)).collect_view()}
        <h3 class="pref-h">{tr().p_muted}</h3>
        {checkbox(c, tr().hide_muted, |s| s.hide_muted, |s, v| s.hide_muted = v)}
    }
}

#[component]
fn PrefMarkRead() -> impl IntoView {
    let c = ctx();
    let g = |s: &Settings| s.mark_read_on_open;
    let set = |s: &mut Settings, v| s.mark_read_on_open = v;
    view! {
        <h3>{tr().p_when_view}</h3>
        {radio(c, "read", tr().p_read_on_open, true, g, set)}
        {radio(c, "read", tr().p_leave_unread, false, g, set)}
        <h3 class="pref-h">{tr().p_read_receipts}</h3>
        {checkbox(c, tr().p_show_read_receipts, |s| s.show_read_receipts, |s, v| s.show_read_receipts = v)}
    }
}

/// "Updates": the background check switch, the installed version, a manual check and the install.
#[component]
fn PrefUpdates() -> impl IntoView {
    let c = ctx();
    view! {
        <h3>{tr().p_updates}</h3>
        {checkbox(c, tr().p_auto_update, |s| s.auto_update, |s, v| s.auto_update = v)}
        <p class="pref-hint">{tr().p_auto_update_hint}</p>
        <h3 class="pref-h">{tr().version(env!("CARGO_PKG_VERSION"))}</h3>
        <UpdateActions/>
    }
}

/// The update status with what can be done about it: "Check for updates", "Update" with the
/// install progress. In Preferences → Updates and on the login screen (`login`), where it lets a
/// user whose sign-in broke get a fixed version (#47); there a build that cannot update itself
/// shows nothing. A manual check works with the background checks turned off.
#[component]
pub(super) fn UpdateActions(#[prop(optional)] login: bool) -> impl IntoView {
    let c = ctx();
    // Result of the last manual check: `Some(Ok)` is "up to date", `Some(Err)` the error text.
    let checked: RwSignal<Option<Result<(), String>>> = RwSignal::new(None);
    let checking = RwSignal::new(false);
    let check = move |_| {
        checking.set(true);
        checked.set(None);
        spawn_local(async move {
            let result = bridge::check_update().await;
            checking.try_set(false);
            checked.try_set(Some(result.map(|status| c.update.set(status))));
        });
    };
    move || {
        let status = if c.live {
            c.update.get()
        } else {
            bridge::UpdateStatus::Unsupported
        };
        match status {
            bridge::UpdateStatus::Unsupported if login => ().into_any(),
            bridge::UpdateStatus::Unsupported => view! { <p class="pref-hint">{tr().update_unsupported}</p> }.into_any(),
            bridge::UpdateStatus::Available { version } => view! {
                <p>{tr().update_available(&version)}</p>
                <div class="pref-actions">
                    <button class="btn primary small" on:click=move |_| ops::install_update(c)>{tr().update_button}</button>
                </div>
            }
            .into_any(),
            bridge::UpdateStatus::Released { version } => view! {
                <p>{tr().update_released(&version)}</p>
                <div class="pref-actions">
                    <button class="btn primary small" on:click=move |_| ops::open_release(c)>{tr().update_download}</button>
                </div>
            }
            .into_any(),
            bridge::UpdateStatus::Installing { percent, .. } => view! {
                <div class="pref-actions">
                    <button class="btn primary small" disabled=true>{tr().updating(percent)}</button>
                </div>
            }
            .into_any(),
            bridge::UpdateStatus::None => view! {
                {move || match checked.get() {
                    Some(Ok(())) => Some(view! { <p>{tr().up_to_date}</p> }.into_any()),
                    Some(Err(e)) => Some(view! { <p class="pref-error">{e}</p> }.into_any()),
                    None => None,
                }}
                <div class="pref-actions">
                    <button class="btn small" disabled=move || checking.get() on:click=check>
                        {move || if checking.get() { tr().checking_updates } else { tr().check_updates }}
                    </button>
                </div>
            }
            .into_any(),
        }
    }
}

/// Custom emoji of the organization, as in Slack's "Customize workspace": "Add emoji" opens the
/// same dialog as the emoji picker; your own can be deleted.
#[component]
fn PrefEmoji() -> impl IntoView {
    let c = ctx();
    let error: RwSignal<Option<String>> = RwSignal::new(None);
    // The emoji to confirm deleting (its message time).
    let deleting: RwSignal<Option<Timestamp>> = RwSignal::new(None);
    // Runs once Telemost answers, maybe after the preferences closed.
    let done = move |r: Result<Vec<mostik_core::custom_emoji::EmojiSet>, String>| match r {
        Ok(sets) => {
            c.custom.set(sets);
            deleting.try_set(None);
        }
        Err(e) => {
            error.try_set(Some(crate::ops::in_own_words(&e)));
        }
    };
    let row =
        move |e: mostik_core::custom_emoji::CustomEmoji, chat: ChatId, taken: bool| {
            let (me, author) = c.snap.with_untracked(|s| {
                let author = s
                    .user(&e.owner)
                    .filter(|u| u.has_name())
                    .map_or_else(|| tr().unknown_user.to_owned(), |u| u.display_name.clone());
                (s.me.clone(), author)
            });
            let mine = e.owner == me;
            let ts = e.ts;
            let code = mostik_core::custom_emoji::caption(&e.name);
            let remove = move |_| {
                let chat = chat.clone();
                spawn_local(async move { done(bridge::delete_custom_emoji(&chat.0, ts).await) });
            };
            let actions = mine.then(|| view! {
            <span class="emoji-actions">
                {move || if deleting.get() == Some(ts) {
                    let remove = remove.clone();
                    view! {
                        <button class="btn small" on:click=move |_| deleting.set(None)>{tr().cancel}</button>
                        <button class="btn danger small" on:click=remove>{tr().delete}</button>
                    }.into_any()
                } else {
                    view! {
                        <button class="btn small" on:click=move |_| deleting.set(Some(ts))>{tr().delete}</button>
                    }.into_any()
                }}
            </span>
        });
            view! {
                <div class="emoji-row">
                    {crate::custom::image(&e, "emoji-preview")}
                    <span class="emoji-label">
                        <span class="emoji-code">{code}</span>
                        <span class="emoji-author">{format!("{} {author}", tr().emoji_author)}</span>
                        {taken.then(|| view! { <span class="emoji-taken">{tr().emoji_taken}</span> })}
                    </span>
                    {actions}
                </div>
            }
        };
    let list = move || {
        let me = c.snap.with(|s| s.me.clone());
        match crate::custom::current(c) {
            Some(set) if !set.emoji.is_empty() || set.taken.iter().any(|e| e.owner == me) => {
                let chat = set.chat_id.clone();
                let taken: Vec<_> = set.taken.into_iter().filter(|e| e.owner == me).collect();
                // Your own first, newest on top; then the others', newest on top.
                let mut emoji = set.emoji;
                emoji.sort_by_key(|e| (e.owner != me, std::cmp::Reverse(e.ts)));
                view! {
                    <div class="emoji-list">
                        {taken.into_iter().map(|e| row(e, chat.clone(), true)).collect_view()}
                        {emoji.into_iter().map(|e| row(e, chat.clone(), false)).collect_view()}
                    </div>
                }
                .into_any()
            }
            _ => view! { <p class="pref-hint">{tr().no_custom_emoji}</p> }.into_any(),
        }
    };
    view! {
        <h3>{tr().custom_emoji}</h3>
        <p class="pref-hint">{tr().custom_emoji_hint}</p>
        {(!c.live).then(|| view! { <p class="pref-error">{tr().emoji_offline}</p> })}
        <div class="pref-actions">
            <button class="btn primary small" disabled=!c.live on:click=move |_| c.adding_emoji.set(true)>{tr().add_emoji}</button>
        </div>
        {move || error.get().map(|e| view! { <p class="pref-error">{e}</p> })}
        {list}
    }
}

/// "Add custom emoji", as in Slack: opened by "Add emoji" at the bottom of the emoji picker.
/// The emoji goes to the organization's service chat and shows up in the picker's custom section.
#[component]
pub(super) fn AddEmojiDialog() -> impl IntoView {
    let c = ctx();
    let file: RwSignal<Option<bridge::PendingFile>> = RwSignal::new(None);
    let name = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error: RwSignal<Option<String>> = RwSignal::new(None);
    let forget = |path: String| {
        spawn_local(async move {
            if let Err(e) = bridge::forget_file(&path).await {
                leptos::logging::warn!("forget_file: {e}");
            }
        })
    };
    let close = move || {
        if let Some(old) = file.try_update(Option::take).flatten() {
            forget(old.path);
        }
        c.adding_emoji.set(false);
    };
    let pick = move |_| {
        spawn_local(async move {
            // The dialog may be closed while the file dialog is open: its signals are gone then.
            match bridge::pick_emoji_image().await {
                Ok(picked) => {
                    let problem = crate::ops::picked_error(&picked);
                    let Some(f) = picked.files.into_iter().next() else {
                        if let Some(problem) = problem {
                            error.try_set(Some(problem));
                        }
                        return;
                    };
                    if name.try_with_untracked(|n| n.trim().is_empty()) == Some(true) {
                        name.try_set(mostik_core::custom_emoji::name_from_file(&f.name));
                    }
                    if let Some(old) = file.try_update(Option::take).flatten() {
                        forget(old.path);
                    }
                    if let Some(Some(unused)) = file.try_set(Some(f)) {
                        forget(unused.path);
                    }
                    error.try_set(problem);
                }
                Err(e) => {
                    error.try_set(Some(e));
                }
            }
        });
    };
    let save = move || {
        if !c.live {
            return error.set(Some(tr().emoji_offline.into()));
        }
        let Some(f) = file.get_untracked() else { return };
        let n = name.get_untracked().trim().trim_matches(':').to_owned();
        let org = current_org(c).map(|o| o.id);
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match bridge::add_custom_emoji(&f.path, &n, org).await {
                Ok(sets) => {
                    c.custom.set(sets);
                    // Only if this dialog is still open, not one opened again after it was closed.
                    if !busy.is_disposed() {
                        close();
                    }
                }
                Err(e) => {
                    error.try_set(Some(crate::ops::in_own_words(&e)));
                }
            }
            busy.try_set(false);
        });
    };
    let ready =
        move || !busy.get() && file.with(Option::is_some) && name.with(|n| !n.trim().trim_matches(':').is_empty());
    view! {
        <Modal class="add-emoji" on_close=Callback::new(move |_| close())>
            <header>
                <h2>{tr().add_emoji_title}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| close()><Icon icon=I::X/></button>
            </header>
            <p class="muted">{tr().custom_emoji_hint}</p>
            <label class="field-label">{tr().emoji_upload_step}</label>
            <div class="add-emoji-upload">
                <div class="add-emoji-preview">
                    {move || file.get().map(|f| view! { <img src=bridge::local_file_url(&f, None) alt=""/> })}
                </div>
                <div>
                    <p class="muted">{tr().emoji_image_hint}</p>
                    <button class="btn small" disabled=move || busy.get() on:click=pick>
                        {move || if file.with(Option::is_some) { tr().emoji_change_image } else { tr().emoji_choose_image }}
                    </button>
                </div>
            </div>
            <label class="field-label">{tr().emoji_name_step}</label>
            <div class="name-input"><span>":"</span>
                <input class="text-input bare" placeholder=tr().emoji_name_ph maxlength="40" prop:value=move || name.get()
                    on:input=move |e| name.set(event_target_value(&e))
                    on:keydown=move |e: ev::KeyboardEvent| if e.key() == "Enter" && ready() { e.prevent_default(); save() }/>
                <span>":"</span>
            </div>
            <p class="muted">{tr().emoji_name_hint}</p>
            {move || error.get().map(|e| view! { <p class="dialog-error">{e}</p> })}
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn primary" disabled=move || !ready() on:click=move |_| save()>
                    {move || if busy.get() { tr().emoji_adding } else { tr().save }}
                </button>
            </div>
        </Modal>
    }
}

/// "Advanced": what Enter does in a message field, and the keyboard shortcuts of this platform,
/// Cmd in place of Ctrl on macOS. The keys that send follow the Enter choice above them; those of
/// the app's own actions can be changed.
#[component]
fn PrefAdvanced() -> impl IntoView {
    let c = ctx();
    let g = |s: &Settings| s.enter_sends;
    let set = |s: &mut Settings, v| s.enter_sends = v;
    // The action whose new keys are awaited, and why the last ones were not taken.
    let recording: RwSignal<Option<Action>> = RwSignal::new(None);
    let refused: RwSignal<Option<(Action, String)>> = RwSignal::new(None);
    let general = move || {
        let mut rows = vec![
            Row::Action(Action::Search),
            Row::Action(Action::Back),
            Row::Action(Action::Forward),
            Row::Action(Action::Preferences),
            Row::Fixed(tr().sc_close, "Esc".to_owned()),
            Row::Action(Action::ZoomIn),
            Row::Action(Action::ZoomOut),
            Row::Action(Action::ZoomReset),
        ];
        // The system's own, from the app menu of macOS.
        if on_mac() {
            rows.push(Row::Fixed(tr().sc_hide_window, keys::label("Ctrl+W")));
            rows.push(Row::Fixed(tr().sc_quit, keys::label("Ctrl+Q")));
        }
        rows
    };
    let field = move || {
        let (send, newline) = keys::send_and_newline(c.settings.with(|s| s.enter_sends));
        vec![
            Row::Fixed(tr().sc_send, send),
            Row::Fixed(tr().sc_newline, newline),
            Row::Fixed(tr().sc_edit_last, "↑".to_owned()),
            Row::Action(Action::Bold),
            Row::Action(Action::Italic),
            Row::Action(Action::Strike),
            Row::Action(Action::Link),
        ]
    };
    let any_own = move || c.settings.with(|s| !s.shortcuts.is_empty());
    view! {
        <h3>{tr().p_enter_to}</h3>
        {radio(c, "enter", tr().p_enter_send, true, g, set)}
        {radio(c, "enter", tr().enter_newline(&keys::label("Ctrl+Enter")), false, g, set)}
        <h3 class="pref-h">{tr().p_shortcuts}</h3>
        <p class="pref-hint">{tr().sc_change_hint}</p>
        <div class="shortcut-group">{tr().sc_general}</div>
        {shortcut_list(general(), recording, refused)}
        <div class="shortcut-group">{tr().sc_message_field}</div>
        {move || shortcut_list(field(), recording, refused)}
        {move || any_own().then(|| view! {
            <button class="link" on:click=move |_| {
                recording.set(None);
                refused.set(None);
                c.settings.update(|s| s.shortcuts.clear());
            }>{tr().sc_reset_all}</button>
        })}
    }
}

/// A row of the shortcut list: an action whose keys can be changed, or fixed keys.
enum Row {
    Action(Action),
    Fixed(&'static str, String),
}

/// Actions with their keys, one per row.
fn shortcut_list(
    rows: Vec<Row>,
    recording: RwSignal<Option<Action>>,
    refused: RwSignal<Option<(Action, String)>>,
) -> impl IntoView {
    view! {
        <dl class="shortcuts">
            {rows.into_iter().map(|row| match row {
                Row::Action(action) => view! {
                    <dt>{action.name()}</dt>
                    <dd><ShortcutKeys action recording refused/></dd>
                }.into_any(),
                Row::Fixed(name, keys) => view! {
                    <dt>{name}</dt>
                    <dd><kbd class="keycap">{keys}</kbd></dd>
                }.into_any(),
            }).collect_view()}
        </dl>
    }
}

/// The keys of an action: a click waits for new keys, Esc or a click elsewhere cancels; keys taken
/// by another action or the system are refused with the reason. "Restore default" goes back to the
/// standard keys.
#[component]
fn ShortcutKeys(
    action: Action,
    recording: RwSignal<Option<Action>>,
    refused: RwSignal<Option<(Action, String)>>,
) -> impl IntoView {
    let c = ctx();
    let button = NodeRef::<leptos::html::Button>::new();
    let waiting = move || recording.get() == Some(action);
    let own = move || c.settings.with(|s| s.shortcuts.contains_key(action.id()));
    // Also on `blur`, which a button focused when "Preferences" closes gets after the list is
    // disposed: the signals may be gone then (as in #61).
    let stop = move || {
        if recording.try_get_untracked() == Some(Some(action)) {
            recording.try_set(None);
        }
    };
    // The keys go to this button only: the app's own shortcuts and Esc closing "Preferences" are
    // listened to on the window, which they do not reach.
    let on_key = move |e: ev::KeyboardEvent| {
        if recording.get_untracked() != Some(action) {
            return;
        }
        e.prevent_default();
        e.stop_propagation();
        let plain = !(e.ctrl_key() || e.alt_key() || e.shift_key() || e.meta_key());
        if e.key() == "Escape" && plain {
            refused.set(None);
            return stop();
        }
        let Some(new) = keys::Shortcut::of(&e) else {
            return;
        };
        // AltGr types text. Undo and redo stay the message field's, even with extra modifiers (⌃⌘Z).
        if e.get_modifier_state("AltGraph") || crate::compose::undo_shortcut(&e).is_some() {
            return refused.set(Some((action, keys::Refusal::System.text())));
        }
        match c.settings.with_untracked(|s| keys::check(&new, action, &s.shortcuts)) {
            Ok(()) => {
                refused.set(None);
                recording.set(None);
                c.settings.update(|s| keys::assign(&mut s.shortcuts, action, &new));
            }
            Err(why) => refused.set(Some((action, why.text()))),
        }
    };
    view! {
        <button class="keycap edit" class:waiting=waiting node_ref=button
            title=move || if waiting() { tr().sc_press_title } else { tr().sc_change }
            on:click=move |_| {
                refused.set(None);
                recording.set(Some(action));
                // A click does not focus a button in WebKit on macOS.
                if let Some(el) = button.get_untracked() {
                    let _ = el.focus();
                }
            }
            on:keydown=on_key
            on:blur=move |_| stop()>
            {move || if waiting() {
                tr().sc_press.to_owned()
            } else {
                c.settings.with(|s| keys::shown(&s.shortcuts, action))
            }}
        </button>
        {move || own().then(|| view! {
            <button class="icon-btn shortcut-reset" title=tr().sc_reset on:click=move |_| {
                recording.set(None);
                // Not while another action has the standard keys now: they would do nothing here.
                match c.settings.with_untracked(|s| keys::check_restore(action, &s.shortcuts)) {
                    Ok(()) => {
                        refused.set(None);
                        c.settings.update(|s| {
                            s.shortcuts.remove(action.id());
                        });
                    }
                    Err(why) => refused.set(Some((action, why.text()))),
                }
            }><Icon icon=I::Reply size=14/></button>
        })}
        {move || refused.get().filter(|(a, _)| *a == action).map(|(_, why)| view! {
            <div class="shortcut-refused">{why}</div>
        })}
    }
}

#[cfg(test)]
mod tests {
    use super::{clock_value, parse_clock};

    #[test]
    fn schedule_times_round_trip_through_the_time_field() {
        for minute in [0, 9 * 60 + 5, 19 * 60, 23 * 60 + 59] {
            assert_eq!(parse_clock(&clock_value(minute)), Some(minute));
        }
        assert_eq!(parse_clock("24:00"), None);
        assert_eq!(parse_clock("12:60"), None);
        assert_eq!(parse_clock(""), None);
    }
}
