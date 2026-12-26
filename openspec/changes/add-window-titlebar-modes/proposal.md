# Proposal

## Why

On Linux Mostik always uses the toolkit/window-manager title bar, which adds a separate native strip above the existing 40px Slack-like top bar. Users who prefer the integrated chrome of VS Code or Zed have no choice today.

Tauri 2 on Linux already supports removing native decorations and letting the Leptos UI draw its own title bar; no new runtime dependency is required.

## What Changes

- Add a Linux `titlebar` preference in **Preferences → Appearance** with two modes:
  - **System** (default): current native title bar/frame;
  - **In-app**: native frame removed and a Leptos-drawn title bar integrated with the application chrome.
- Persist the choice in UI settings and in a small backend window-state file so it can be applied when the main window is created, before the web UI loads.
- Apply a changed mode by saving it and automatically restarting Mostik through the clean restart path; GTK cannot safely replace decorations on an already visible Wayland window.
- In **In-app** mode:
  - reuse the existing 40px workspace top bar as the drag region and place minimize / maximize-restore / close controls in it;
  - provide a minimal title-bar strip with drag region and window controls on Splash and Login screens;
  - preserve `Close to tray`, double-click maximize, window resizing and keyboard behavior.
- Keep Windows and macOS on the native title bar; call, login and popup windows keep native decorations.
- Add Russian/English labels, window-control icons, minimal capability permissions, unit tests and verification tasks.
- An earlier GTK header-bar experiment is removed; an old saved GTK choice falls back to System.

## Capabilities

### New Capabilities

- `window-titlebar`: selection, persistence, rendering and window-management behavior of System and in-app (Leptos) title bar modes on Linux.

### Modified Capabilities

None.

## Impact

- **UI**: `app/ui/src/settings.rs`, `app/ui/src/bridge.rs`, `app/ui/src/app/preferences.rs`, `app/ui/src/app.rs`, `app/ui/src/app/topbar.rs`, `app/ui/src/app/titlebar.rs`, `app/ui/src/app/topbar.css`, `app/ui/assets/css/base.css`, `app/ui/src/i18n.rs`, `app/ui/src/icons.rs`.
- **Backend**: `app/src-tauri/src/main.rs`, `app/src-tauri/src/backend/prefs.rs`, `app/src-tauri/src/backend.rs`, `app/src-tauri/src/window_frame.rs`, `app/src-tauri/src/update.rs`.
- **IPC contract**: `crates/mostik-ipc/src/cmd.rs` (preference field), `permissions/app-commands.toml`, capability test.
- **Dependencies**: none added.
- **Platforms**: Linux only for the new mode; Windows/macOS behavior unchanged.
