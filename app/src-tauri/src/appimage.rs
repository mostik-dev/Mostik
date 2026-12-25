//! Mostik inside an AppImage: other programs started from it, and its own GStreamer.
//!
//! The AppImage runtime points `LD_LIBRARY_PATH`, `PATH`, `GIO_MODULE_DIR`, `XDG_DATA_DIRS` and
//! the like into its mount. A program started from Mostik with that environment would load the
//! image's libraries instead of its own: the browser crashes on them, and the AppImage restarted
//! after an update would hold on to the old mount. Every such program starts via [`outside`].

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use crate::spelling::IDENTIFIER;

/// The variable that names the file of GStreamer's registry: what it has learned of its plugins.
const REGISTRY: &str = "GST_REGISTRY_1_0";

/// The registry [`own_media_registry`] has chosen, if it has.
static OWN_REGISTRY: OnceLock<OsString> = OnceLock::new();

/// The mount of the running AppImage, if Mostik runs from one.
fn appdir() -> Option<String> {
    std::env::var("APPDIR").ok().filter(|d| !d.is_empty())
}

/// The GStreamer of the AppImage, which plays the page's videos, keeps its registry in Mostik's
/// cache folder, not in the system's (`~/.cache/gstreamer-1.0`). Each would otherwise write that
/// file with only its own plugins, and the system's programs would look through all of theirs
/// again after every start of Mostik. Not when the user has chosen a registry. Before any thread
/// starts.
pub fn own_media_registry() {
    if appdir().is_none() {
        return;
    }
    let Some(ours) = registry_path(std::env::var_os("XDG_CACHE_HOME"), std::env::var_os("HOME")) else {
        return;
    };
    let ours = ours.into_os_string();
    match std::env::var_os(REGISTRY) {
        // Left by the Mostik before this one: Tauri restarts the app with its environment.
        Some(set) if set == ours => {}
        Some(_) => return,
        None if std::env::var_os("GST_REGISTRY").is_some() => return,
        // SAFETY: called at the start of `main`, before Tauri or anything else starts a thread.
        None => unsafe { std::env::set_var(REGISTRY, &ours) },
    }
    let _ = OWN_REGISTRY.set(ours);
}

/// The registry's file in Mostik's cache folder. GStreamer makes the folders it lacks.
fn registry_path(cache_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    Some(cache_dir(cache_home, home)?.join("gstreamer-1.0/registry.bin"))
}

/// Mostik's cache folder, where Tauri keeps it: in `$XDG_CACHE_HOME` or `~/.cache`.
pub fn cache_dir(cache_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let cache = cache_home
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| home.map(|home| PathBuf::from(home).join(".cache")))?;
    Some(cache.join(IDENTIFIER))
}

/// Prepares `command` to run outside the AppImage: the environment from [`clean_env`] and a
/// working directory off the mount (AppRun starts the app in it), so that a browser that outlives
/// Mostik does not keep the old mount busy. Outside an AppImage nothing changes.
pub fn outside(command: &mut Command) {
    let Some(appdir) = appdir() else {
        return;
    };
    command.env_clear();
    let vars = without_own_registry(std::env::vars_os(), OWN_REGISTRY.get());
    command.envs(clean_env(vars, &appdir));
    // AppRun keeps the directory the app was started from in OWD; HOME if that is gone too.
    let cwd = ["OWD", "HOME"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find(|d| d.is_dir() && !d.starts_with(&appdir))
        .unwrap_or_else(|| "/".into());
    command.current_dir(cwd);
}

/// The environment without the registry Mostik chose for its own GStreamer (`own`), which other
/// programs have no use for; one the user has chosen stays.
fn without_own_registry(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
    own: Option<&OsString>,
) -> impl Iterator<Item = (OsString, OsString)> {
    vars.into_iter()
        .filter(move |(key, value)| !(key == REGISTRY && Some(value) == own))
}

/// The environment without what points into the AppImage mount `appdir`: such entries of
/// path lists are removed, and a variable left with nothing is dropped.
fn clean_env(vars: impl IntoIterator<Item = (OsString, OsString)>, appdir: &str) -> Vec<(OsString, OsString)> {
    vars.into_iter()
        .filter_map(|(key, value)| match value.to_str() {
            Some(v) if v.contains(appdir) => {
                let kept: Vec<&str> = v
                    .split(':')
                    .filter(|part| !part.is_empty() && !part.contains(appdir))
                    .collect();
                (!kept.is_empty()).then(|| (key, kept.join(":").into()))
            }
            _ => Some((key, value)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::{clean_env, registry_path, without_own_registry};

    #[test]
    fn the_registry_goes_to_the_cache_folder_of_mostik() {
        let at = |cache: Option<&str>, home: Option<&str>| registry_path(cache.map(Into::into), home.map(Into::into));
        let expected = |dir: &str| Some(PathBuf::from(dir).join("dev.mostik.client/gstreamer-1.0/registry.bin"));
        assert_eq!(at(Some("/c"), Some("/home/me")), expected("/c"));
        // A relative XDG_CACHE_HOME is not used, as the XDG spec says.
        assert_eq!(at(Some("c"), Some("/home/me")), expected("/home/me/.cache"));
        assert_eq!(at(None, Some("/home/me")), expected("/home/me/.cache"));
        assert_eq!(at(None, None), None);
    }

    #[test]
    fn other_programs_get_no_registry_of_mostik() {
        let vars = |registry: &str| {
            [("GST_REGISTRY_1_0", registry), ("HOME", "/home/me")].map(|(k, v)| (OsString::from(k), OsString::from(v)))
        };
        let own = OsString::from("/home/me/.cache/dev.mostik.client/gstreamer-1.0/registry.bin");
        let left: Vec<_> = without_own_registry(vars(own.to_str().unwrap()), Some(&own)).collect();
        assert_eq!(left, [("HOME".into(), "/home/me".into())]);
        // One the user has chosen is theirs to keep.
        let theirs = vars("/home/me/gst.bin");
        for own in [Some(&own), None] {
            assert_eq!(without_own_registry(theirs.clone(), own).collect::<Vec<_>>(), theirs);
        }
    }

    fn cleaned(vars: &[(&str, &str)], appdir: &str) -> Vec<(String, String)> {
        let vars = vars.iter().map(|(k, v)| ((*k).into(), (*v).into()));
        clean_env(vars, appdir)
            .into_iter()
            .map(|(k, v)| (k.into_string().unwrap(), v.into_string().unwrap()))
            .collect()
    }

    #[test]
    fn mount_entries_are_dropped() {
        let env = cleaned(
            &[
                ("PATH", "/tmp/.mount_Old/usr/bin/:/usr/bin:/tmp/.mount_Old/bin"),
                ("LD_LIBRARY_PATH", "/tmp/.mount_Old/usr/lib"),
                ("XDG_DATA_DIRS", "/tmp/.mount_Old/usr/share:/usr/share"),
                ("GTK_DATA_PREFIX", "/tmp/.mount_Old"),
                ("PWD", "/tmp/.mount_Old/usr"),
                ("HOME", "/home/me"),
            ],
            "/tmp/.mount_Old",
        );
        let expected = [
            ("PATH", "/usr/bin"),
            ("XDG_DATA_DIRS", "/usr/share"),
            ("HOME", "/home/me"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        assert_eq!(env, expected);
    }

    #[test]
    fn a_mount_path_inside_a_value_counts_too() {
        let env = cleaned(
            &[("GST_PLUGIN_PATH", "x=/tmp/.mount_Old/lib:/usr/lib")],
            "/tmp/.mount_Old",
        );
        assert_eq!(env, [("GST_PLUGIN_PATH".to_owned(), "/usr/lib".to_owned())]);
    }
}
