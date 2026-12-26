# Tasks

## 1. Linux D-Bus sender

- [x] 1.1 Add pinned Linux `zbus = "=6.2.1"` dependency and `linux_notify` worker with persistent connection
- [x] 1.2 Send `Notify` with app name `Mostik`, `desktop-entry = Mostik`, default action, sound hint and optional `image-path`
- [x] 1.3 Handle `ActionInvoked` / `NotificationClosed` on the same connection and route payloads to shared `notification_tapped`
- [x] 1.4 Refactor notification click routing in `main.rs` and update `backend::open_target` map type

## 2. Avatar cache and hints

- [x] 2.1 Add avatar URL validation, TLS/proxy HTTP client, image validation, atomic cache in `app_cache_dir/avatars`
- [x] 2.2 Deduplicate concurrent fetches and expose cached path lookup
- [x] 2.3 Add `Shared.avatars` learned from users and pass author/remembered avatar id to notifications
- [x] 2.4 Use bounded first-download wait with app-icon fallback while keeping background caching

## 3. Integration with existing notifications

- [x] 3.1 Route Linux message, plugin-chat and preview notifications through `PendingNotice` / `linux_notify`
- [x] 3.2 Preserve system sound/DND hints and Mostik custom sound behavior
- [x] 3.3 Keep `tauri-plugin-notification` path on Windows/macOS
- [x] 3.4 Add unit tests for avatar URL validation and app/desktop identity; live D-Bus send/close check

## 4. Verification

- [x] 4.1 Run `cargo fmt --all --check`, workspace clippy/tests, UI/wasm checks, and `openspec validate --strict`
- [ ] 4.2 Manually verify on GNOME: sender avatar in banner/notification center, app icon fallback, per-app settings binding, click opens message/plugin chat, sound/DND still works
