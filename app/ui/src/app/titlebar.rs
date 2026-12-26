//! In-app title bar: window controls for the workspace top bar and the strip on Splash/Login.

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::bridge;
use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::settings::Titlebar;

use super::scoped_window_listener;
use super::state::Ctx;

/// Resolves a chosen mode against the current platform.
pub(super) fn resolve(mode: Titlebar, linux: bool) -> Titlebar {
    match mode {
        Titlebar::Custom if linux => Titlebar::Custom,
        _ => Titlebar::System,
    }
}

/// The effective title bar mode after checking what the platform can offer.
pub(super) fn effective(c: Ctx) -> Titlebar {
    resolve(c.settings.with(|s| s.titlebar), crate::settings::on_linux())
}

/// Whether the Leptos-drawn title bar should be shown in this window.
pub(super) fn is_custom(c: Ctx) -> bool {
    bridge::available() && effective(c) == Titlebar::Custom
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
    view! {
        <div class="titlebar-strip" data-tauri-drag-region="deep">
            <WindowControls/>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_is_only_available_on_linux() {
        assert_eq!(resolve(Titlebar::System, false), Titlebar::System);
        assert_eq!(resolve(Titlebar::Custom, false), Titlebar::System);
        assert_eq!(resolve(Titlebar::System, true), Titlebar::System);
        assert_eq!(resolve(Titlebar::Custom, true), Titlebar::Custom);
    }
}
