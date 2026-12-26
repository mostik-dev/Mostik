# Proposal

## Why

Linux notifications currently go through `tauri-plugin-notification`, which does not expose
GNOME's `image-path` or `desktop-entry` hints. Message notifications show the Mostik app icon
instead of the sender's avatar, and GNOME identifies the notification source only by the
executable name rather than the installed `Mostik.desktop` application, so per-app notification
settings and grouping are not explicitly bound.

Both needs share one fix: send Linux notifications through a small direct D-Bus sender that can
carry the freedesktop hints while preserving click actions, actions payloads and the existing
sound/Do Not Disturb behavior.

## What Changes

- Add a Linux D-Bus notification worker (persistent `zbus` session connection) that sends `Notify`
  with:
  - `image-path` for the sender's avatar;
  - `desktop-entry = Mostik` and app name `Mostik`, matching the installed `Mostik.desktop`;
  - `sound-name` when system sound is requested by the existing option.
- Fetch sender avatars from the existing public `files.messenger.yandex.net/<AvatarId>?size=small`
  host using the app's TLS/proxy setup:
  - cache them in `app_cache_dir/avatars` with atomic writes and image validation;
  - deduplicate concurrent fetches;
  - show notifications immediately with the app icon when no cached avatar exists and wait at
    most a short timeout for a first download, falling back to the app icon on failure.
- Keep notification activation working on Linux by handling `ActionInvoked` and
  `NotificationClosed` on the same persistent connection and routing payloads to the existing
  `notification_tapped` handler (message target and plugin chat).
- Remember sender avatars from learned users so notifications that carry no `author` still have
  an avatar when known.
- Keep Windows/macOS on the existing `tauri-plugin-notification` behavior.
- Add direct Linux dependency `zbus = "=6.2.1"` (already present transitively in `Cargo.lock`).

## Capabilities

### New Capabilities

- `notification-avatar-and-app-id`: sender avatar image hints and GNOME per-app identity for
  Linux desktop notifications.

### Modified Capabilities

None.

## Impact

- Backend: `app/src-tauri/src/linux_notify.rs`, `app/src-tauri/src/backend/avatars.rs`,
  `app/src-tauri/src/backend/notify.rs`, `app/src-tauri/src/backend.rs`,
  `app/src-tauri/src/main.rs`, `app/src-tauri/src/backend/events.rs` indirectly via shared state.
- Dependencies: `zbus = "=6.2.1"` on Linux (existing lock version; no new system packages).
- Existing sound/DND settings and close/click behavior remain compatible.
