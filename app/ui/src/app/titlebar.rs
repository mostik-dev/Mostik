//! In-app title bar: window controls for the workspace top bar and the strip on Splash/Login.

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::bridge;
use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::settings::{Titlebar, on_mac};

use super::scoped_window_listener;
use super::state::{Ctx, ctx};

/// Whether the running window was created without the system title bar and the UI draws it.
pub(super) fn is_custom(c: Ctx) -> bool {
    bridge::available() && c.window_frame.get().is_some_and(|frame| frame == Titlebar::Custom)
}

/// Whether the in-app title bar draws its own minimize, maximize and close buttons. macOS keeps
/// the native traffic lights over the bar instead.
pub(super) fn draws_controls(c: Ctx) -> bool {
    shows_controls(c.window_frame.get(), bridge::available(), on_mac())
}

pub(super) fn shows_controls(frame: Option<Titlebar>, live: bool, mac: bool) -> bool {
    live && !mac && frame == Some(Titlebar::Custom)
}

/// Whether the "Applies after Mostik restarts" line is shown: the chosen mode differs from the one
/// the running window was created with.
pub(super) fn restart_note(applied: Option<Titlebar>, chosen: Titlebar) -> bool {
    applied.is_some_and(|applied| applied != chosen)
}

/// Left padding for the macOS native traffic lights, independent of the UI zoom.
pub(super) fn traffic_lights_left(zoom: u32) -> f64 {
    let zoom = if zoom == 0 { 100 } else { zoom };
    86.0 * 100.0 / f64::from(zoom)
}

fn document_mode(frame: Option<Titlebar>, live: bool, mac: bool) -> &'static str {
    match frame {
        Some(Titlebar::Custom) if live => {
            if mac {
                "overlay"
            } else {
                "custom"
            }
        }
        _ => "system",
    }
}

/// Tells the stylesheet which frame the running window has, so overlays start below the bar.
pub(super) fn mark_document(c: Ctx) {
    let Some(root) = document().document_element() else {
        return;
    };
    let mode = document_mode(c.window_frame.get(), bridge::available(), on_mac());
    let _ = root.set_attribute("data-titlebar", mode);
}

/// Minimize, maximize/restore and close for the main window.
#[component]
pub(super) fn WindowControls() -> impl IntoView {
    let maximized = RwSignal::new(false);
    if bridge::available() {
        spawn_local(async move {
            if let Ok(value) = bridge::window_is_maximized().await {
                maximized.set(value);
            }
        });
    }
    scoped_window_listener(ev::resize, move |_| {
        if !bridge::available() {
            return;
        }
        spawn_local(async move {
            if let Ok(value) = bridge::window_is_maximized().await {
                maximized.set(value);
            }
        });
    });
    let minimize = move |_| {
        if bridge::available() {
            spawn_local(async move {
                let _ = bridge::window_minimize().await;
            });
        }
    };
    let toggle = move |_| {
        if bridge::available() {
            spawn_local(async move {
                let _ = bridge::window_toggle_maximize().await;
            });
        }
    };
    let close = move |_| {
        if bridge::available() {
            spawn_local(async move {
                let _ = bridge::window_close().await;
            });
        }
    };
    let label = move || {
        if maximized.get() {
            tr().window_restore
        } else {
            tr().window_maximize
        }
    };
    view! {
        <div class="window-controls" data-tauri-drag-region="false">
            <button class="wc-btn" title=tr().window_minimize aria-label=tr().window_minimize on:click=minimize>
                <Icon icon=I::WindowMinimize size=16/>
            </button>
            <button class="wc-btn" title=label aria-label=label on:click=toggle>
                {move || view! {
                    <Icon icon=if maximized.get() { I::WindowRestore } else { I::WindowMaximize } size=16/>
                }}
            </button>
            <button class="wc-btn close" title=tr().close aria-label=tr().close on:click=close>
                <Icon icon=I::X size=16/>
            </button>
        </div>
    }
}

/// Drag strip with window controls for the main window's Splash and Login screens.
#[component]
pub(super) fn TitleBarStrip() -> impl IntoView {
    let c = ctx();
    view! {
        <div class="titlebar-strip" data-tauri-drag-region="deep">
            <Show when=move || draws_controls(c)>
                <WindowControls/>
            </Show>
        </div>
    }
}

/// Whether press `e` starts a window drag: on an element of the drag region, not one it leaves out
/// (`data-tauri-drag-region="false"`), and not on a control.
pub(crate) fn drag_press(e: &web_sys::Event) -> bool {
    let Some(el) = e
        .target()
        .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
    else {
        return false;
    };
    let control = el
        .closest("button, a, input, textarea, select, [role=button], [contenteditable]")
        .ok()
        .flatten()
        .is_some();
    let region = el.closest("[data-tauri-drag-region]").ok().flatten();
    !control && region.is_some_and(|r| r.get_attribute("data-tauri-drag-region").as_deref() != Some("false"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_mode_reflects_the_frame_the_window_was_created_with() {
        assert_eq!(document_mode(Some(Titlebar::System), true, false), "system");
        assert_eq!(document_mode(Some(Titlebar::Custom), true, false), "custom");
        assert_eq!(document_mode(Some(Titlebar::Custom), true, true), "overlay");
        assert_eq!(document_mode(None, true, false), "system");
        assert_eq!(document_mode(Some(Titlebar::Custom), false, false), "system");
        assert_eq!(document_mode(Some(Titlebar::Custom), true, false), "custom");
    }

    #[test]
    fn the_restart_note_is_shown_only_when_the_choice_differs_from_the_running_window() {
        assert!(restart_note(Some(Titlebar::System), Titlebar::Custom));
        assert!(restart_note(Some(Titlebar::Custom), Titlebar::System));
        assert!(!restart_note(Some(Titlebar::Custom), Titlebar::Custom));
        assert!(!restart_note(None, Titlebar::Custom));
    }

    #[test]
    fn macos_keeps_the_native_window_buttons() {
        assert!(!shows_controls(Some(Titlebar::Custom), true, true));
        assert!(shows_controls(Some(Titlebar::Custom), true, false));
        assert!(!shows_controls(Some(Titlebar::System), true, false));
        assert!(!shows_controls(Some(Titlebar::Custom), false, false));
    }

    #[test]
    fn the_mac_traffic_lights_keep_their_physical_padding() {
        assert_eq!(traffic_lights_left(100), 86.0);
        assert_eq!(traffic_lights_left(200), 43.0);
        assert_eq!(traffic_lights_left(50), 172.0);
        assert_eq!(traffic_lights_left(0), 86.0);
    }
}
