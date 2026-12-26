# Design

## Context

See `proposal.md` for motivation and `specs/window-titlebar/spec.md` for behavior. Current constraints:

- `app/src-tauri/tauri.conf.json` defines the `main` window with `create: false`; it is built in `app/src-tauri/src/main.rs` (`create_main_window`) from `WebviewWindowBuilder::from_config`.
- UI settings live in `localStorage` (`app/ui/src/settings.rs`) and reach the backend through `set_preferences` (`PrefsArgs`), after the main window already exists.
- `window_size.rs` persists the main window size in `app_data_dir/window.json`; its JSON shape is pinned by a test.
- `tao` sets `set_decorated(false)` and, on Wayland, attaches an empty CSD titlebar at construction to prevent server-side decorations. Calling `set_titlebar`/`set_decorated` on an already visible GTK Wayland window leaves black surfaces and warns, so mode changes restart Mostik instead of re-decorating live.
- The main capabilities file (`app/src-tauri/capabilities/default.json`) lists permissions exactly and is asserted by a test in `main.rs`. Only the `main` window receives them; call/login/popup windows are outside this capability.

## Goals / Non-Goals

**Goals:**

- One user setting with two Linux modes: System and In-app (Leptos title bar).
- Safe switching by persisting the choice and automatically restarting Mostik before window creation.
- Zero new runtime dependencies.
- Preserve existing top-bar height, themes, icons, close-to-tray behavior, and native decorations for all other windows and platforms.

**Non-Goals:**

- GTK `GtkHeaderBar` mode (removed as unreliable/visually unhelpful).
- Changing title bars on Windows or macOS.
- Customizing the Yandex call/login/popup windows.

## Decisions

### D1: Preference contract and persistence

Add a `Titlebar` enum with values `System` and `Custom`; serialize as lowercase strings (kebab-case). Put it in the UI `Settings` with legacy-tolerant deserialization (`gtk-header-bar` and unknown values resolve to `System`) and in `mostik-ipc::cmd` for `PrefsArgs`, mirroring how `TrayIcon` is duplicated across the UI and IPC boundary. Default is `System`.

The main window is created before the webview can read `localStorage`, so the backend also persists the selected mode in `app_data_dir/window-frame.json` through a small `window_frame` module. It is loaded in `create_main_window` before building the window. The UI sends the value in `PrefsArgs` on every settings save; when the title bar mode changes, `set_preferences` updates the backend state, persists the file and calls `update::restart_for_titlebar` (the same clean handover as update/crash restarts, including AppImage handling). The restart applies the mode in `create_main_window` before the window is shown.

A separate file keeps `window.json` and its pinned size test untouched. Unknown/unavailable values or non-Linux platforms resolve to `System`.

### D2: Window creation

For Linux + `Custom`, `create_main_window` builds the main window with `.decorations(false).visible(false)` before showing it, letting `tao` install its Wayland CSD workaround at construction. After `build()` it updates the backend prefs to the effective mode and shows the window. System uses the normal decorated builder.

The existing call/login/popup window builders are not changed, so only `main` is affected. No GTK titlebar manipulation is performed at runtime.

### D3: Leptos in-app title bar

Render the custom chrome only for the main window when `Custom` is effective and the UI has a Tauri backend:

- In **Workspace**, extend the existing 40px `.topbar` (`app/ui/src/app/topbar.rs`) instead of adding another row: it becomes the drag region, and minimize / maximize-restore / close buttons are placed in `.topbar-right` after the existing controls. Use Tauri's `data-tauri-drag-region="deep"` so empty areas drag, while buttons/inputs/links remain interactive; Tauri's injected drag script already handles double-click maximize.
- On **Splash** and **Login** (`app/ui/src/app.rs`), add a minimal absolute 40px title-bar strip with the same drag region and controls, using the existing frame theme variables.
- Add a `titlebar` module (controls, strip, effective-mode resolution) and helpers in `app/ui/src/bridge.rs` calling the Tauri window plugin commands. Grant only the minimal `core:window` permissions in `capabilities/default.json` (start dragging, internal toggle maximize, minimize, toggle maximize, close, is-maximized) and update the exact-capability test in `main.rs`. Close continues to emit the existing `CloseRequested` path, so Close to tray works unchanged.
- Track maximized state via the existing window resize listener plus `is_maximized`, switching the maximize/restore icon. Add Lucide-style icons and Russian/English tooltip/aria labels.
- On non-Linux, or when running the browser demo, the component is not rendered.

### D4: Preferences UI

Add a **Title bar** section to **Preferences → Appearance** on Linux in the live app. Two radio choices: System and In-app. A hint explains that changing it restarts Mostik. Selecting a mode updates `Settings`, which saves to localStorage and calls `set_preferences`; the backend persists and restarts automatically. An unavailable saved choice resolves to System.

### D5: Persistence and compatibility

- No new fields/files → System, identical to current behavior.
- Removed `gtk-header-bar` stored value → System; unknown backend file/string → System with a diagnostic eprintln on bad persisted state.
- Rollback: remove the preference field and window-frame file handling; existing `window.json` and user data are untouched.

## Risks / Trade-offs

- **Restart on mode change** → Brief app restart when switching framing; clearly noted in Preferences; avoids GTK black-surface corruption on live Wayland windows.
- **Lost native title-bar affordances** → System remains available; custom mode supports Alt+F4, double-click maximize, drag-to-snap and 5px resize edges through Tauri/tao; custom buttons have accessible labels.
- **Splash/Login cannot be moved/closed in frameless mode** → The title-bar strip renders in every main-window phase.
- **Capability broadening** → Grant only the six specific window commands, only to `main`, and keep the exact-list test updated.
- **Window size changes on first launch after switching** → Verify inner-size persistence and maximize transitions; window.json remains independent.
