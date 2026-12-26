# Proposal

## Why

Mostik plays its own notification WAV files through `rodio`. That bypasses GNOME's per-application sound setting and Do Not Disturb mode, so notifications can still make noise while the desktop is muted for notifications. Linux notification servers already support playing a themed sound for an application notification, and GNOME exposes Do Not Disturb through `org.gnome.desktop.notifications` `show-banners`.

## What Changes

- Add a Linux-only preference **System sound and Do Not Disturb** under Preferences → Notifications.
- When enabled:
  - Mostik does not play its own sound; the notification server is asked to play the standard `message-new-instant` sound;
  - when GNOME Do Not Disturb is active (`org.gnome.desktop.notifications` `show-banners = false`), no sound hint is sent and no Mostik sound is played;
  - the notification itself is still submitted to the notification server, so the desktop decides whether to show or queue it;
  - the same behavior applies to message notifications, plugin-chat notifications, and the notification preview.
- When disabled (the default), Mostik keeps its selected custom sound and existing behavior.
- Preserve quiet/silent message semantics (`Alert::Quiet` never asks for a sound; `Alert::Silent` never shows a notification).
- Persist the option in UI settings and `PrefsArgs`; hide it outside Linux/the live app and leave other platforms unchanged.

## Capabilities

### New Capabilities

- `system-notification-sound`: Linux opt-in system notification sound and GNOME Do Not Disturb handling for Mostik notifications.

### Modified Capabilities

None.

## Impact

- UI: `app/ui/src/settings.rs`, `app/ui/src/bridge.rs`, `app/ui/src/app/preferences.rs`, `app/ui/src/i18n.rs`.
- Backend: `app/src-tauri/src/backend.rs`, `app/src-tauri/src/backend/prefs.rs`, `app/src-tauri/src/backend/notify.rs`.
- IPC: `crates/mostik-ipc/src/cmd.rs` (`PrefsArgs`).
- Dependencies: none; uses existing `tauri-plugin-notification` and `gtk::gio` (`gio` re-export) on Linux.
