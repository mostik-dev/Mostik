# Spec Delta

## Purpose

Lets Linux users delegate notification sounds to the desktop notification server and respect GNOME Do Not Disturb instead of playing Mostik-owned sounds regardless of desktop notification policy.

## ADDED Requirements

### Requirement: Optional system notification sound on Linux

Preferences → Notifications SHALL offer a "System sound and Do Not Disturb" option on Linux in the live app. The option SHALL default to off so existing Mostik sound choices remain unchanged. The value SHALL be persisted in settings, sent to the backend, and hidden on non-Linux platforms. When enabled, the custom Mostik sound selector SHALL be disabled because the desktop owns the sound choice.

#### Scenario: Default preserves Mostik sounds
- **WHEN** the user has not enabled the option
- **THEN** Mostik continues playing its selected notification sound itself, including message, plugin-chat, and preview notifications

#### Scenario: Enabling delegates sound to the system
- **WHEN** the option is enabled in the live Linux app
- **THEN** the setting is saved and sent to the backend, and the custom sound selector is disabled in Preferences

#### Scenario: Legacy and non-Linux settings
- **WHEN** settings have no value for this option or Mostik runs on Windows or macOS
- **THEN** the option is treated as off and the UI hides it

### Requirement: Native notification sound delivery

When the option is enabled on Linux and no sound is suppressed, Mostik SHALL ask the notification server to play the standard `message-new-instant` sound via a `sound-name` notification hint and SHALL NOT call its own sound playback for that notification. This SHALL apply to message notifications, plugin-chat notifications, and the test notification preview.

#### Scenario: Ordinary message with system sound
- **WHEN** the option is enabled, GNOME is not in Do Not Disturb, and a normal message triggers a notification
- **THEN** the notification carries the `message-new-instant` sound hint and Mostik's `rodio` playback is not invoked

#### Scenario: Quiet messages stay quiet
- **WHEN** a message is sent without sound (`Alert::Quiet`) and the option is enabled
- **THEN** the notification is shown without a sound hint and without Mostik sound playback

#### Scenario: Preview uses the selected source
- **WHEN** the user clicks the notification preview action
- **THEN** with the option off Mostik plays its selected sound and shows the test notification; with the option on it shows the test notification with the system sound request and plays no separate Mostik sound

### Requirement: GNOME Do Not Disturb detection

On Linux with the option enabled, Mostik SHALL detect GNOME Do Not Disturb without spawning processes by reading `org.gnome.desktop.notifications` `show-banners` through GIO. The check SHALL only apply in a GNOME session; a missing schema or other desktop SHALL mean Do Not Disturb is inactive. The state SHALL be read for every notification so toggling it needs no restart.

#### Scenario: GNOME desktop detection
- **WHEN** `XDG_CURRENT_DESKTOP` contains `GNOME` and the notification schema exists
- **THEN** `show-banners = false` is treated as Do Not Disturb active and `true` as inactive

#### Scenario: Non-GNOME Linux desktop
- **WHEN** the session is not GNOME or the GNOME notification schema is missing
- **THEN** Mostik treats Do Not Disturb as inactive without failing or spawning a settings command

#### Scenario: Do Not Disturb changes at runtime
- **WHEN** the user toggles GNOME Do Not Disturb while Mostik is running
- **THEN** the next eligible notification observes the new state without restarting Mostik

### Requirement: No sound during GNOME Do Not Disturb

When the option is enabled and GNOME Do Not Disturb is active, Mostik SHALL NOT play its own sound and SHALL NOT send a notification sound hint. The notification itself SHALL still be submitted to the desktop notification server.

#### Scenario: Do Not Disturb suppresses sound
- **WHEN** the option is enabled and GNOME `show-banners` is false
- **THEN** notifications are still sent to the server, but neither a sound hint nor Mostik sound playback occurs

### Requirement: Non-Linux behavior unchanged

On Windows and macOS the new preference SHALL NOT be shown and the existing notification and sound behavior SHALL remain unchanged.

#### Scenario: Windows or macOS
- **WHEN** Mostik runs outside Linux
- **THEN** the preference is hidden, backend sound handling is not changed, and existing notification sounds still play as before
