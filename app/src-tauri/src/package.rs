//! A new deb or rpm of Mostik, installed by the system's package manager (see update.rs).
//!
//! Not by the updater plugin: it runs `dpkg -i` or `rpm -U`, which bring no new dependencies (dpkg
//! then leaves the package half installed), and asks for the password twice more after it was declined.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// The kind of package this Mostik was installed from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Package {
    Deb,
    Rpm,
}

/// Why an update was not installed.
#[derive(Debug)]
pub enum Failed {
    /// The user closed the password window.
    Declined,
    /// It did not get to the install: another try may do.
    NotStarted(String),
    /// The package manager did not install it, or could not be asked to.
    Refused(String),
}

/// What pkexec exits with when its password window is closed.
const PKEXEC_DECLINED: i32 = 126;

/// What zypper exits with when it installed the package and has something to add: restart the system,
/// restart zypper, some repositories were skipped (such as Mostik's own, until its key is accepted),
/// a script of some package failed.
const ZYPPER_INSTALLED: [i32; 4] = [102, 103, 106, 107];

/// Installs `bytes`, a package already checked against its signature. Asks for an administrator's
/// password; blocks until all is done.
pub fn install(package: Package, bytes: &[u8]) -> Result<(), Failed> {
    let not_started = |e: std::io::Error| Failed::NotStarted(e.to_string());
    // A folder only this user can look into: nobody else can put another package there.
    let dir = private_dir().map_err(not_started)?;
    let file = dir.path().join(match package {
        Package::Deb => "mostik.deb",
        Package::Rpm => "mostik.rpm",
    });
    std::fs::File::create_new(&file)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(not_started)?;
    let command = command(package, &file, Path::new("/usr/bin/zypper").exists());
    let status = Command::new("pkexec")
        .args(&command)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| Failed::Refused(format!("pkexec: {e}")))?;
    match status.code() {
        Some(code) if installed(&command[0], code) => Ok(()),
        Some(PKEXEC_DECLINED) => Err(Failed::Declined),
        _ => Err(Failed::Refused(format!("{}: {status}", command[0]))),
    }
}

fn installed(manager: &str, code: i32) -> bool {
    code == 0 || (manager == "zypper" && ZYPPER_INSTALLED.contains(&code))
}

/// A new folder for this user only, whatever the umask: by itself it would go by that.
fn private_dir() -> std::io::Result<tempfile::TempDir> {
    let mut dir = tempfile::Builder::new();
    dir.prefix("mostik-update-");
    #[cfg(unix)]
    dir.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    dir.tempdir()
}

/// The package manager's command to install `file` without questions.
fn command(package: Package, file: &Path, zypper: bool) -> Vec<String> {
    let args: &[&str] = match package {
        // The system's own updates may hold the lock for a while.
        Package::Deb => &["apt-get", "-o", "DPkg::Lock::Timeout=120", "install", "-y"],
        // The signature is checked already, by Mostik's own key.
        Package::Rpm if zypper => &["zypper", "--non-interactive", "install", "--allow-unsigned-rpm"],
        Package::Rpm => &["dnf", "install", "-y"],
    };
    let file = file.to_string_lossy().into_owned();
    args.iter().map(|a| (*a).to_owned()).chain([file]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each system gets its own package manager, one that brings the dependencies too.
    #[test]
    fn a_package_goes_to_the_manager_of_its_system() {
        let of = |package, zypper| command(package, Path::new("/tmp/x/mostik"), zypper);
        assert_eq!(of(Package::Deb, false)[0], "apt-get");
        assert_eq!(of(Package::Rpm, false), ["dnf", "install", "-y", "/tmp/x/mostik"]);
        assert_eq!(of(Package::Rpm, true)[0], "zypper");
        assert_eq!(of(Package::Rpm, true).last().unwrap(), "/tmp/x/mostik");
    }

    /// The package waits for the administrator's password where nobody else can replace it.
    #[cfg(unix)]
    #[test]
    fn the_folder_of_a_package_is_the_users_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = private_dir().unwrap();
        assert_eq!(dir.path().metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }

    /// zypper skips Mostik's repository until its key is accepted, and says so by its exit code.
    #[test]
    fn a_remark_of_zypper_is_not_a_failure() {
        assert!(installed("zypper", 0) && installed("zypper", 106));
        assert!(!installed("zypper", 8) && !installed("zypper", 104) && !installed("dnf", 106));
        assert!(!installed("zypper", PKEXEC_DECLINED));
    }
}
