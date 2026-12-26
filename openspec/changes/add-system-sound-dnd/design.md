# Design

## Context

See `proposal.md` and `specs/system-notification-sound/spec.md` for motivation and behavior.

- Notification display and sound live in `app/src-tauri/src/backend/notify.rs`; `notify()`, `notify_plugin()`, and `test_notification()` use `tauri-plugin-notification`, which on Linux calls `notify-rust` via D-Bus (`org.freedesktop.Notifications`).
- The plugin exposes `.sound(name)` to request a `sound-name` hint; its Linux path sends only `sound-name` hints.
- Mostik currently calls `crate::sound::play(&prefs.sound)` after showing message and plugin notifications; the UI plays the same sound before `test_notification`.
- Preferences live in `localStorage` (`app/ui/src/settings.rs`) and are forwarded via `PrefsArgs` to backend `Prefs` (`backend.rs`, `backend/prefs.rs`).
- On Linux the app already links GTK 3; `gtk::gio` is available without adding a dependency. GNOME Shell uses `org.gnome.desktop.notifications` `show-banners` as the Do Not Disturb switch (verified in the session: `true` when banners are allowed).
- GNOME Shell 50.1 reports `sound` in `GetCapabilities` and handles `sound-name`, `sound-file`, `image-path`, `desktop-entry`, and `replaces_id` (the latter two are not needed by this change).

## Goals / Non-Goals

**Goals:**

- One opt-in checkbox that delegates sound to the system notification server and respects GNOME Do Not Disturb.
- Preserve existing custom sound behavior by default and preserve Quiet/Silent alert semantics.
- No subprocesses or new dependencies; hide the option on non-Linux.

**Non-Goals:**

- Changing avatar, notification grouping/replacement, read-state dismissal, or desktop-entry hints.
- Detecting Do Not Disturb on non-GNOME desktops.
- Changing the incoming call ringtone or Mostik's Telemost-synced "Do not disturb" pause.

## Decisions

### D1: Preference and UI

Add `system_sound: bool` (default `false`) to UI `Settings`, `PrefsArgs` (`#[serde(default)]`), and backend `Prefs`. Map it in `bridge::set_preferences`.

In `PrefNotifications` (`app/ui/src/app/preferences.rs`), when `c.live && on_linux()`, render a checkbox after the sound selector:

- label: "System sound and Do Not Disturb" / "Системный звук и «Не беспокоить»";
- hint: sound is played by the notification server and respects GNOME Do Not Disturb;
- disable the custom sound `<select>` while the checkbox is on;
- "Show example" plays Mostik sound only when the option is off; otherwise `test_notification` requests the system sound.

Settings `#[serde(default)]` keeps old profiles compatible. Non-Linux builds hide the control and backend resolves the option as false through a Linux-only check.

### D2: Backend sound choice and GNOME Do Not Disturb

Add a small helper in `backend/notify.rs`:

- `system_sound_enabled(prefs)` is `cfg!(target_os = "linux") && prefs.system_sound`;
- `gnome_dnd()` returns false outside Linux/GNOME. On Linux it checks that `XDG_CURRENT_DESKTOP` contains `GNOME` (Ubuntu reports `ubuntu:GNOME`), safely looks up the `org.gnome.desktop.notifications` schema via `gtk::gio::SettingsSchemaSource::default().and_then(|s| s.lookup(..., true))`, creates `gtk::gio::Settings::new("org.gnome.desktop.notifications")`, and returns `!settings.boolean("show-banners")`. No schema means no DND check, not an error; no subprocesses.

When `system_sound_enabled` is true and `gnome_dnd()` is false, add `.sound("message-new-instant")` to the notification builder; skip `crate::sound::play`. When `gnome_dnd()` is true, submit the notification without `.sound` and without playback. When disabled, keep current `rodio` playback. `Alert::Quiet` remains silent in both modes and `Alert::Silent` still returns before showing anything.

`test_notification` reads backend prefs and adds `.sound("message-new-instant")` under the same rule; it is safe when called from the UI preview. The UI only plays `rodio` preview when `system_sound` is false.

### D3: GNOME semantics

Using the notification server's `message-new-instant` sound lets GNOME apply its per-app sound switch and its DND policy. Skipping the hint when `show-banners` is false makes DND suppression deterministic even if the app plays its own sound path; the notification is still sent so GNOME can queue/list it according to the shell policy. The option is evaluated on every notification, so toggling Do Not Disturb works without restart.

## Risks / Trade-offs

- **GNOME sound theme may not have `message-new-instant`** → it is the freedesktop sound-naming standard; verify audibly on the target GNOME; a later fallback could try `sound-file` through a custom D-Bus sender, but no extra complexity now.
- **GNOME schema present on a non-GNOME session** → guarded by `XDG_CURRENT_DESKTOP` containing `GNOME`, so KDE/other sessions do not get muted by an unrelated schema.
- **No sound in some containers/desktop configurations** → the notification is still shown; Mostik no longer blocks the UI because sound playback is delegated.
- **Preview double sound** → explicitly branch in the UI so only one of `rodio` or the system notification sound is used.
- **DND detection only covers GNOME** → documented scope; other Linux DEs still receive notification sound hints.
