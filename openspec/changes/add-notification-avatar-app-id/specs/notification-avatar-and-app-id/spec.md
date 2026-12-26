# Spec Delta

## Purpose

Makes Linux message notifications identify Mostik as the installed application in GNOME and show
the sender's avatar, while retaining click-to-open actions and the existing sound and Do Not
Disturb behavior.

## ADDED Requirements

### Requirement: Sender avatar in Linux notifications

When a message notification has a known sender `AvatarId`, Mostik SHALL download and cache the
small public avatar image and pass its local path as the freedesktop `image-path` hint. The image
SHALL be validated before caching, writes SHALL be atomic, and concurrent requests for the same
avatar SHALL share one download. If the avatar is unavailable or the fetch fails, the notification
SHALL still be shown with the app icon fallback.

#### Scenario: Cached avatar is shown
- **WHEN** a message from a sender with a cached avatar triggers a notification
- **THEN** the notification carries the avatar file path as `image-path` without waiting for a
  network request

#### Scenario: First avatar download
- **WHEN** a message arrives from a sender whose avatar is not cached
- **THEN** Mostik starts the download, waits at most a short bounded time for it, and sends the
  notification with the avatar when ready or with the app icon fallback when the time or download
  fails; the downloaded file is cached for later messages

#### Scenario: Invalid or missing avatar
- **WHEN** the sender has no avatar id or the remote response is not a valid image or exceeds the
  size limit
- **THEN** Mostik shows the notification with the app icon and does not create a broken cache file

#### Scenario: Known sender without repeated author payload
- **WHEN** a notification arrives without `author` but the sender's avatar was learned earlier
- **THEN** Mostik still uses that remembered avatar for the notification

### Requirement: GNOME per-application notification identity

On Linux, Mostik SHALL send notifications over D-Bus with app name `Mostik` and the hint
`desktop-entry = Mostik`, matching the installed `Mostik.desktop` (GNOME appends `.desktop`). This
SHALL bind notifications to Mostik so GNOME groups them and applies Mostik's per-application
notification and sound settings.

#### Scenario: GNOME recognizes Mostik as the source
- **WHEN** a Linux notification is sent
- **THEN** its D-Bus notification includes `desktop-entry = Mostik` and app name `Mostik`

#### Scenario: Existing system sound and DND
- **WHEN** system sound is enabled and GNOME DND is off
- **THEN** the D-Bus notification includes `sound-name = message-new-instant`; when DND is active
  neither the hint nor Mostik playback is used

### Requirement: Linux notification actions retain routing

The Linux Direct D-Bus sender SHALL offer the default action on notifications and SHALL listen for
`ActionInvoked` and `NotificationClosed` on its persistent session connection. A default action
SHALL invoke the same message/plugin-chat routing as the Tauri notification plugin.

#### Scenario: Clicking a message notification
- **WHEN** the user activates a Linux message notification
- **THEN** Mostik shows the main window and emits the same message-open event as before

#### Scenario: Clicking a plugin-chat notification
- **WHEN** the user activates a Linux plugin-chat notification
- **THEN** Mostik opens that plugin's chat event as before

#### Scenario: Notification closed
- **WHEN** the desktop closes a notification
- **THEN** Mostik forgets its payload mapping

### Requirement: Non-Linux behavior unchanged

Windows and macOS SHALL keep using `tauri-plugin-notification` with the existing icon, action and
sound behavior.

#### Scenario: Non-Linux notification
- **WHEN** Mostik shows a notification on Windows or macOS
- **THEN** it uses the existing plugin path and does not compile or call the Linux D-Bus sender
