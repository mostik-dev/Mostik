//! Persists the Linux title bar mode for the main window.
//!
//! The UI keeps its settings in `localStorage`, but the main window is built before that page
//! loads. The chosen mode is therefore mirrored in `window-frame.json` in the app data folder and
//! read in [`crate::create_main_window`].

use std::path::{Path, PathBuf};

use mostik_ipc::cmd::Titlebar;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime};

const FILE: &str = "window-frame.json";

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
        std::fs::create_dir_all(parent)?;
    }
    let stored = Stored { titlebar };
    std::fs::write(path, serde_json::to_vec(&stored)?)
}

/// The title bar mode saved for the next start; System when missing or unreadable.
pub fn load<R: Runtime>(app: &AppHandle<R>) -> Titlebar {
    path(app).map_or(Titlebar::System, |path| load_path(&path))
}

/// Saves the chosen title bar mode for the next start.
pub fn save<R: Runtime>(app: &AppHandle<R>, titlebar: Titlebar) {
    let Some(path) = path(app) else {
        return;
    };
    if let Err(e) = save_path(&path, titlebar) {
        eprintln!("could not save the window frame setting: {e}");
    }
}

/// Resolves a saved/requested mode against the current platform.
pub fn effective(titlebar: Titlebar) -> Titlebar {
    if cfg!(target_os = "linux") {
        titlebar
    } else {
        Titlebar::System
    }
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

    #[test]
    fn custom_is_only_effective_on_linux() {
        assert_eq!(effective(Titlebar::System), Titlebar::System);
        let expected = if cfg!(target_os = "linux") {
            Titlebar::Custom
        } else {
            Titlebar::System
        };
        assert_eq!(effective(Titlebar::Custom), expected);
    }
}
