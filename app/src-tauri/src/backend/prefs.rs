//! Settings from the UI: the window title, the unread mark and zoom, and the preferences the
//! backend needs.

use mostik_ipc::cmd::{self, Args, BadgeArgs, Out, PrefsArgs, TitleArgs, ZoomArgs};
use tauri::{AppHandle, Manager};

use super::{AppState, Prefs, TrayItems, text};

/// Main window title: the UI language and the unread count, as in Slack.
#[tauri::command]
pub fn set_window_title(app: AppHandle, args: Args<cmd::SetWindowTitle>) -> Result<Out<cmd::SetWindowTitle>, String> {
    let TitleArgs { title } = args;
    let window = app.get_webview_window("main").ok_or("no main window")?;
    window.set_title(&title).map_err(|e| e.to_string())
}

/// The unread mark from the UI, sent when it changes: a dot on the tray icon, and on Windows the
/// taskbar button, on macOS the Dock icon (see [`crate::badge`]).
#[tauri::command]
pub fn set_unread_badge(app: AppHandle, args: Args<cmd::SetUnreadBadge>) -> Result<Out<cmd::SetUnreadBadge>, String> {
    let BadgeArgs { badge, count } = args;
    crate::badge::show(&app, badge, count).map_err(|e| e.to_string())
}

/// UI zoom from "Preferences → Accessibility" and Ctrl+= / Ctrl+-.
#[tauri::command]
pub fn set_zoom(app: AppHandle, args: Args<cmd::SetZoom>) -> Result<Out<cmd::SetZoom>, String> {
    let ZoomArgs { scale } = args;
    let window = app.get_webview_window("main").ok_or("no main window")?;
    window.set_zoom(scale.clamp(0.5, 2.0)).map_err(|e| e.to_string())
}

/// The title bar mode the running main window was created with.
#[tauri::command]
pub fn window_frame(app: AppHandle) -> Out<cmd::WindowFrame> {
    crate::window_frame::applied(&app)
}

/// Settings from the UI that the backend needs: notifications, previews and language.
#[tauri::command]
pub fn set_preferences(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::SetPreferences>,
) -> Result<Out<cmd::SetPreferences>, String> {
    let PrefsArgs {
        notify,
        preview,
        lang,
        sound,
        tray_icon,
        spell_check,
        close_to_tray,
        titlebar,
        status_schedule,
    } = args;
    let english = lang == "en";
    if let Some(main) = app.get_webview_window("main") {
        crate::webview::spell_check(&main, spell_check);
    }
    // The running window keeps the frame it was created with; the chosen mode is applied on the
    // next start.
    let (_, save) = crate::window_frame::on_preference_change(
        crate::window_frame::applied(&app),
        crate::window_frame::load(&app),
        titlebar,
    );
    // Said after all else is applied: the UI shows it in place of "Applies after Mostik restarts".
    let frame_saved = save.is_none_or(|titlebar| crate::window_frame::save(&app, titlebar));
    let (mut restyle, mut other_language) = (false, false);
    if let Ok(mut p) = state.prefs.lock() {
        restyle = p.tray_icon != tray_icon;
        other_language = p.english != english;
        *p = Prefs {
            notify,
            preview,
            english,
            sound,
            tray_icon,
            close_to_tray,
            status_schedule,
        };
    }
    // The schedule may have changed, or arrived for the first time after launch.
    super::status_schedule::wake(&app);
    if restyle {
        let _ = crate::badge::restyle(&app);
    }
    if other_language {
        // Apart: this is the window's thread, and the plugins may be waiting for the password store.
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || super::plugins::speak(&app));
    }
    if let Some(items) = app.try_state::<TrayItems>() {
        let _ = items.open.set_text(text(&app, "Открыть Мостик", "Open Mostik"));
        let _ = items.quit.set_text(text(&app, "Выйти", "Quit"));
    }
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(text(
            &app,
            "Мостик | неофициальный клиент Телемост",
            "Mostik | unofficial Telemost client",
        )));
    }
    if frame_saved {
        Ok(())
    } else {
        Err(cmd::FRAME_NOT_SAVED.into())
    }
}
