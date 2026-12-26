# Design

## Context

See `proposal.md` and the spec for behavior. Current constraints:

- `tauri-plugin-notification 2.8.1` exposes `.icon(path)`, `.sound(name)`, `.extra(...)` and
  actions, but on Linux sends only `sound-name` hints and hardcodes `replaces_id = 0`. It cannot
  send `image-path` or `desktop-entry`.
- GNOME Shell 50.1 (`notificationDaemon.js`) reads `image-path` / `image-data` for the notification
  content icon, and reads `desktop-entry` to resolve `${appId}.desktop` for the application source
  and policy.
- The installed deb contains `Mostik.desktop` (plus a `NoDisplay` `mostik.desktop` for KWin); the
  existing GNOME notification policy key is `mostik` with stored application id `Mostik.desktop`.
  Passing `desktop-entry = Mostik` resolves the standard `Mostik.desktop` app id and matches that
  policy after GNOME canonicalizes the key.
- `User.avatar` is an `AvatarId`; the UI's public URL is
  `https://files.messenger.yandex.net/<id>?size=small` (or `middle`). The backend receives the
  author on pushes, and `Shared::learn_names` sees users from snapshots/fetches.
- Existing notification sound option uses `sound-name` through the plugin; the custom sender must
  keep that behavior and its GNOME DND check.

## Goals / Non-Goals

**Goals:**

- Send Linux notifications through one persistent D-Bus connection with `image-path`,
  `desktop-entry`, app name, actions and `sound-name`.
- Cache downloaded avatars safely and never hold a notification for a slow network longer than a
  short bounded wait.
- Keep Linux click routing (message target and plugin chat) working; keep other OS unchanged.

**Non-Goals:**

- Notification replacement/coalescing (`replaces_id`) and dismissal on read (separate TODOs).
- Inline reply or additional action buttons.
- Changing Windows/macOS notification transport or their icons.
- Adding new system packages or replacing the existing sound/DND preference semantics.

## Decisions

### D1: Linux D-Bus worker in `linux_notify.rs`

Use `zbus = "=6.2.1"` (already in `Cargo.lock` transitively through `notify-rust`; direct Linux
dependency pinned) with a dedicated OS thread running `zbus::block_on`. The thread owns:
- one session `Connection`;
- a `MessageStream` for `ActionInvoked` and `NotificationClosed` on
  `/org/freedesktop/Notifications`;
- a `shown: HashMap<u32, serde_json::Map>` of activation payloads by server notification id.

Other threads enqueue `Notice` over `tokio::sync::mpsc::unbounded_channel`. Sending uses
`Notify` with signature `susssasa{sv}i`: app name `Mostik`, replaces id `0`, app icon fallback,
summary/body, actions `["default", ""]`, hints map (with `desktop-entry`, optional `image-path`,
optional `sound-name`), timeout `-1`. On `ActionInvoked` with action `"default"`, it calls
`crate::notification_tapped(&app, "tap", &payload)`. `NotificationClosed` removes the id. The
worker uses one connection for sending and listening, matching GNOME's requirement that signals
stay associated with the sending connection.

### D2: Extract routing helper

Move the body of `open_from_notification` into `main.rs::notification_tapped(app, action, extra)`
taking a `serde_json::Map`. The Tauri plugin `on_action` callback (non-Linux, and harmless on
Linux) converts `ActionPerformed` extra into that map and calls the same helper. The Linux worker
calls it directly. `backend::open_target` changes to accept the same map type.

### D3: Avatar pipeline in `backend/avatars.rs`

- Validate `AvatarId` as plain path segments (same rule as public sticker ids) and build
  `https://files.messenger.yandex.net/<id>?size=small`, mapping through
  `mostik_yandex::endpoints::service_url` for the debug stand.
- Use the existing `mostik_yandex::net::http_tls()` platform verifier/proxy setup with a 5s connect
  / 10s total timeout and redirects up to 3. Enforce a 2 MiB response cap and validate with
  `image::guess_format`.
- Store under `app_cache_dir/avatars/<sha256(id)>.img`; serialize concurrent calls per avatar id
  with an `Arc<tokio::sync::Mutex<()>>` map; write a `.tmp` file then rename atomically. Read the
  cached file first with no network.
- `Shared` gains `avatars: BTreeMap<UserId, AvatarId>`, filled in `learn_names` from `User.avatar`.
  Notification picks `author.avatar` or the remembered id.

### D4: Bounded wait and immediate fallback

`PendingNotice` in `notify.rs` carries title, text, app icon, optional avatar id, optional sound
name and extra payload. On Linux:
- cached avatar path → enqueue immediately with `image-path`;
- no cached avatar → spawn a fetch task that sends its result through a oneshot; a second task waits
  at most 1200 ms for it and enqueues with `image-path` if it arrived, otherwise with app icon only.
  The fetch task keeps running and fills cache for subsequent notifications, so the notification
  never waits for the full network timeout.

`notify_plugin` and `test_notification` use the same Linux sender with no avatar; message
notifications pass the optional avatar. Non-Linux builds keep the `tauri-plugin-notification`
builder with `.icon`, `.extra`, and unchanged own-sound playback.

### D5: App identity constants

`linux_notify.rs` uses `APP_NAME = "Mostik"` and `DESKTOP_ENTRY = "Mostik"` with a unit test
documenting `Mostik.desktop`. GNOME appends `.desktop` itself; the installed Tauri menu file is
`Mostik.desktop` and the existing GNOME policy is `mostik` / `Mostik.desktop`.

## Risks / Trade-offs

- **GNOME shows avatar as an additional notification image** → that is the standard
  `image-path` rendering (`message-icon`) and does not replace the source app icon; app icon is
  preserved for the source header.
- **First message from a new sender may show app icon** → bounded 1.2 s wait trades first-avatar
  latency for notification promptness; subsequent messages use the cached photo.
- **Direct D-Bus service may not support image-path** → hints are standard XDG; GNOME 50 reads
  them; non-GNOME servers fall back to app icon rendering without failing `Notify`.
- **Linux action routing differs from plugin** → shared `notification_tapped` helper keeps exact
  payload (`chat`, `ts`, `thread`, `plugin`) routing; unit/live checks and manual click must verify.
- **New direct dependency** → `zbus 6.2.1` already exists in the lock via `notify-rust`; pinned to
  that version and enabled only on Linux; no new runtime system packages.
