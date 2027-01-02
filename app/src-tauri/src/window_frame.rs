//! Persists the title bar mode for the main window.
//!
//! The UI keeps its settings in `localStorage`, but the main window is built before that page
//! loads. The chosen mode is therefore mirrored in `window-frame.json` in the app data folder and
//! read in [`crate::create_main_window`]. Changes take effect on the next start.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mostik_ipc::cmd::Titlebar;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime};

const FILE: &str = "window-frame.json";

/// The frame the running main window was created with.
#[derive(Default)]
pub struct Applied(Mutex<Titlebar>);

impl Applied {
    pub fn get(&self) -> Titlebar {
        self.0.lock().map(|mode| *mode).unwrap_or_default()
    }

    pub fn set(&self, titlebar: Titlebar) {
        if let Ok(mut mode) = self.0.lock() {
            *mode = titlebar;
        }
    }
}

/// The frame the running main window was created with.
pub fn applied<R: Runtime>(app: &AppHandle<R>) -> Titlebar {
    app.try_state::<Applied>()
        .map(|applied| applied.get())
        .unwrap_or_default()
}

/// Records the frame the running main window was created with.
pub fn set_applied<R: Runtime>(app: &AppHandle<R>, titlebar: Titlebar) {
    if let Some(applied) = app.try_state::<Applied>() {
        applied.set(titlebar);
    }
}

/// What the running window keeps and what is saved for the next start after a preference change:
/// the running window keeps the frame it was created with, and only a changed choice is written.
pub fn on_preference_change(running: Titlebar, saved: Titlebar, requested: Titlebar) -> (Titlebar, Option<Titlebar>) {
    (running, (saved != requested).then_some(requested))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Stored {
    titlebar: Titlebar,
}

fn path<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|dir| dir.join(FILE))
}

fn load_path(path: &Path) -> Titlebar {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Titlebar::System,
        Err(e) => {
            eprintln!("could not read the window frame setting: {e}");
            return Titlebar::System;
        }
    };
    match serde_json::from_str::<Stored>(&text) {
        Ok(stored) => stored.titlebar,
        Err(e) => {
            eprintln!("could not parse the window frame setting: {e}");
            Titlebar::System
        }
    }
}

fn save_path(path: &Path, titlebar: Titlebar) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        crate::folders::make(parent)?;
    }
    let stored = Stored { titlebar };
    // Whole or not at all: a write cut short (a full disk) leaves the last saved mode.
    let part = path.with_extension("json.part");
    std::fs::write(&part, serde_json::to_vec(&stored)?)?;
    std::fs::rename(&part, path)
}

/// The title bar mode saved for the next start; System when missing or unreadable.
pub fn load<R: Runtime>(app: &AppHandle<R>) -> Titlebar {
    path(app).map_or(Titlebar::System, |path| load_path(&path))
}

/// Saves the chosen title bar mode for the next start; false when it could not.
pub fn save<R: Runtime>(app: &AppHandle<R>, titlebar: Titlebar) -> bool {
    let Some(path) = path(app) else {
        return false;
    };
    save_path(&path, titlebar)
        .inspect_err(|e| eprintln!("could not save the window frame setting: {e}"))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_mode_survives_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert_eq!(load_path(&path), Titlebar::System);
        save_path(&path, Titlebar::Custom).unwrap();
        assert_eq!(load_path(&path), Titlebar::Custom);
    }

    #[test]
    fn a_damaged_file_falls_back_to_system() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(load_path(&path), Titlebar::System);
        std::fs::write(&path, r#"{"titlebar":"something-else"}"#).unwrap();
        assert_eq!(load_path(&path), Titlebar::System);
    }

    /// A changed preference is saved for the next start, while the running window keeps its frame.
    #[test]
    fn the_running_frame_keeps_the_mode_it_was_created_with() {
        assert_eq!(
            on_preference_change(Titlebar::Custom, Titlebar::Custom, Titlebar::System),
            (Titlebar::Custom, Some(Titlebar::System))
        );
        assert_eq!(
            on_preference_change(Titlebar::System, Titlebar::Custom, Titlebar::Custom),
            (Titlebar::System, None)
        );
    }

    #[test]
    fn applied_state_keeps_the_created_frame() {
        let applied = Applied::default();
        assert_eq!(applied.get(), Titlebar::System);
        applied.set(Titlebar::Custom);
        assert_eq!(applied.get(), Titlebar::Custom);
    }
}
