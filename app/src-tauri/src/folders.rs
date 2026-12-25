//! The folders of Mostik in the user's home (its data and its cache) are open to the user only, on
//! Linux and macOS: the session of the page, pictures and what plugins keep are in them. On Windows a
//! user's `AppData` is closed to others as it is.

use std::io;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

/// Makes `dir`, the data or the cache folder or one in them, with what is missing above it: for the user
/// only. What is there already stays as it is. For every folder made there: the user may delete them
/// while Mostik runs.
pub fn make(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Makes the folders, or closes to others those that let them in. To be called before anything writes
/// there: whatever comes first would make them open to all. Mostik starts also when it does not work out.
#[cfg(unix)]
pub fn close_to_others() {
    use mostik_plugin_api::runner::places;
    for dir in [places::data_dir(), cache_dir()].into_iter().flatten() {
        if let Err(e) = close(&dir) {
            eprintln!("{} may be open to other users: {e}", dir.display());
        }
    }
}

/// The cache folder, as Tauri names it, without the app.
#[cfg(target_os = "linux")]
fn cache_dir() -> Option<PathBuf> {
    let home = std::env::home_dir().map(PathBuf::into_os_string);
    crate::appimage::cache_dir(std::env::var_os("XDG_CACHE_HOME"), home)
}

/// The cache folder, as Tauri names it, without the app.
#[cfg(target_os = "macos")]
fn cache_dir() -> Option<PathBuf> {
    let caches = std::env::home_dir()?.join("Library/Caches");
    Some(caches.join(mostik_plugin_api::runner::places::IDENTIFIER))
}

/// Makes `dir`; one of the user's that is there already loses the rights of others. A link stays, its
/// folder is the one closed. Looked at and closed through one open file: another folder put in its place
/// meanwhile is not touched.
#[cfg(unix)]
fn close(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    make(dir)?;
    let folder = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(dir)?;
    let meta = folder.metadata()?;
    // SAFETY: a plain call without arguments.
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other("it belongs to another user"));
    }
    if meta.mode() & 0o077 != 0 {
        folder.set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o7700))?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;

    fn mode(dir: &Path) -> u32 {
        std::fs::metadata(dir).unwrap().mode() & 0o777
    }

    #[test]
    fn a_folder_is_made_for_the_user_only() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("share/dev.mostik.client");
        close(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
    }

    #[test]
    fn a_folder_open_to_others_is_closed_with_its_files_kept() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("dev.mostik.client");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("kept"), "x").unwrap();
        for (before, after) in [(0o755, 0o700), (0o710, 0o700), (0o700, 0o700), (0o500, 0o500)] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(before)).unwrap();
            close(&dir).unwrap();
            assert_eq!(mode(&dir), after, "{before:o}");
        }
        assert_eq!(std::fs::read_to_string(dir.join("kept")).unwrap(), "x");
    }

    #[test]
    fn a_linked_folder_stays_linked() {
        let temp = tempfile::tempdir().unwrap();
        let (real, link) = (temp.path().join("real"), temp.path().join("link"));
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        close(&link).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(mode(&real), 0o700);
    }

    #[test]
    fn what_is_no_folder_is_an_error_and_stays() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file");
        std::fs::write(&file, "x").unwrap();
        assert!(close(&file).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");
    }

    #[test]
    fn a_folder_of_another_user_is_an_error() {
        // SAFETY: a plain call without arguments.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let before = mode(Path::new("/"));
        let error = close(Path::new("/")).unwrap_err();
        assert!(error.to_string().contains("another user"), "{error}");
        assert_eq!(mode(Path::new("/")), before);
    }

    #[test]
    fn a_folder_deleted_meanwhile_is_made_again_for_the_user_only() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("dev.mostik.client");
        close(&cache).unwrap();
        std::fs::remove_dir(&cache).unwrap();
        make(&cache.join("emoji")).unwrap();
        assert_eq!((mode(&cache), mode(&cache.join("emoji"))), (0o700, 0o700));
    }
}
