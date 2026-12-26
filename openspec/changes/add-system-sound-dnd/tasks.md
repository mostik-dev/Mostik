# Tasks

## 1. Settings and IPC

- [x] 1.1 Add `system_sound: bool` defaulting to false to UI `Settings` and `PrefsArgs` (`#[serde(default)]`)
- [x] 1.2 Map `system_sound` in `app/ui/src/bridge.rs` and backend `Prefs`/`set_preferences`
- [x] 1.3 Add/extend tests for legacy settings defaults and `PrefsArgs` serialization

## 2. Preferences UI

- [x] 2.1 Add Russian/English labels and hint for "System sound and Do Not Disturb"
- [x] 2.2 Show the checkbox on Linux in the live app, disable the custom sound selector while enabled, and hide the option elsewhere
- [x] 2.3 Make the notification preview play Mostik sound only when system sound is off

## 3. Backend sound and DND

- [x] 3.1 Add Linux system-sound helper and GNOME DND detection through `gtk::gio` without subprocesses
- [x] 3.2 Apply system sound to message notifications and plugin-chat notifications, preserving Quiet/Silent handling
- [x] 3.3 Apply system sound to the test notification preview
- [x] 3.4 Verify no new dependencies and no sound playback when GNOME DND is active or when system sound is enabled

## 4. Verification

- [x] 4.1 Run `cargo fmt --all --check`, workspace clippy/tests, wasm UI clippy, and `openspec validate --strict`
- [x] 4.2 Manually verify on GNOME: option on/off, sound preview, DND on/off without restart, mute sound selector behavior
