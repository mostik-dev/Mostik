# Tasks

## 1. Contract and settings

- [x] 1.1 Add the title bar mode enum (`System`, `Custom`) with `System` default and legacy-tolerant serde to UI settings and `mostik-ipc::cmd`
- [x] 1.2 Add the title bar field to `Settings` and `PrefsArgs`, and map it in `app/ui/src/bridge.rs`
- [x] 1.3 Add unit tests for default/legacy settings and enum serialization

## 2. Backend persistence and restart

- [x] 2.1 Add `window_frame` backend module with `window-frame.json` load/save in `app_data_dir`, safe fallback to `System` for missing/unknown/invalid values, and tests
- [x] 2.2 Load the persisted mode in `create_main_window` before building the window; build Custom with `decorations(false)` on Linux before showing, and keep window-size persistence
- [x] 2.3 Wire `set_preferences` to persist a changed mode and restart Mostik through the clean restart path (`update::restart_for_titlebar`, including AppImage handling)

## 3. Leptos in-app title bar

- [x] 3.1 Add window-control icons and Russian/English labels/tooltips/aria strings
- [x] 3.2 Add bridge helpers for minimize, toggle maximize, close, and querying maximized state; grant only the minimal `core:window` permissions to the `main` capability
- [x] 3.3 Integrate the drag region and window controls into the existing 40px workspace `TopBar`, using `data-tauri-drag-region="deep"` so interactive controls remain clickable
- [x] 3.4 Add a minimal 40px drag/control strip for Splash and Login, and theme styles for normal/hover/close states
- [x] 3.5 Track maximized state on resize/control clicks and keep Close to tray semantics unchanged
- [x] 3.6 Hide custom chrome when the effective mode is not Custom and add helper tests

## 4. Preferences UI

- [x] 4.1 Add the Title bar section to Preferences → Appearance with System and In-app choices on Linux
- [x] 4.2 Ensure selecting a mode saves settings and restarts Mostik to apply it, with the restart hint shown in Preferences
- [x] 4.3 Remove the abandoned GTK HeaderBar option and map its old stored value to System

## 5. Verification

- [x] 5.1 Run `cargo fmt --all --check`, workspace clippy/tests, wasm UI build, and `openspec validate --strict`
- [ ] 5.2 Manually test both modes on GNOME Wayland and X11: drag, edge resize, double-click maximize, minimize/maximize/restore/close, close-to-tray, Splash/Login, Preferences, and persisted relaunch
- [ ] 5.3 Verify call/login/popup windows and non-Linux builds keep native decorations, and no new system packages are required
