# Spec Delta

## Purpose

Lets Linux users choose how the main Mostik window is framed: by the system window manager or by a title bar drawn in the Leptos UI, with safe fallback on other platforms.

## ADDED Requirements

### Requirement: Title bar mode preference on Linux

On Linux, Preferences → Appearance SHALL offer a title bar mode choice with System and In-app options. The default SHALL be System. The selected mode SHALL be persisted, restored on the next launch, and applied to the main window by automatically restarting Mostik. Existing settings without this field SHALL load as System; an old removed GTK choice SHALL also resolve to System.

#### Scenario: Fresh profile uses the system frame
- **WHEN** Mostik starts on Linux with no saved title bar preference
- **THEN** the main window uses the native system title bar and Preferences shows System selected

#### Scenario: Choosing In-app restarts Mostik
- **WHEN** the user selects In-app in Preferences
- **THEN** Mostik saves the choice and restarts, and after the restart the main window uses the in-app title bar

#### Scenario: Legacy settings remain compatible
- **WHEN** settings saved by an older Mostik version contain no title bar field or the removed GTK choice
- **THEN** they load with the System title bar mode

### Requirement: In-app Leptos title bar

In-app mode SHALL remove native window decorations from the main window and render window chrome in the UI. In Workspace the existing 40px top bar SHALL remain the drag area and host minimize, maximize/restore, and close controls. Splash and Login screens SHALL also provide a draggable strip with those controls. Dragging and double-click maximize SHALL work, controls SHALL reflect maximized state, and closing SHALL keep the existing Close to tray behavior.

#### Scenario: Dragging the workspace
- **WHEN** the user drags an empty part of the top bar in In-app mode
- **THEN** the main window moves, while clicks on buttons, links, inputs, and the search field still activate those controls

#### Scenario: Window controls work on every main-window screen
- **WHEN** the user is on Workspace, Splash, or Login and clicks minimize, maximize/restore, or close
- **THEN** the main window performs the corresponding action, and the maximize button reflects whether the window is maximized

#### Scenario: Double-click and edge resizing
- **WHEN** the user double-clicks the drag region or drags a window edge in In-app mode
- **THEN** the window toggles maximized state or resizes as on a natively decorated window

### Requirement: Window mode scope

Only the main window SHALL use the selected title bar mode. The call window, login window, popup windows and all non-Linux windows SHALL keep their existing native decorations.

#### Scenario: Other windows stay native
- **WHEN** In-app mode is active and Mostik opens a call, login, or popup window
- **THEN** that window keeps its native title bar and controls

#### Scenario: Non-Linux platforms
- **WHEN** Mostik runs on Windows or macOS
- **THEN** the existing native window framing is unchanged
