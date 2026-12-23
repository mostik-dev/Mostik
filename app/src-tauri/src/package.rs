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

/// Installs `bytes`, a package already checked against its signature. Asks for an administrator's
/// password; blocks until all is done.
pub fn install(package: Package, bytes: &[u8]) -> Result<(), Failed> {
    let not_started = |e: std::io::Error| Failed::NotStarted(e.to_string());
    // A folder only this user can look into: nobody else can put another package there.
    let dir = tempfile::Builder::new()
        .prefix("mostik-update-")
        .tempdir()
        .map_err(not_started)?;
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
        Some(0) => Ok(()),
        Some(PKEXEC_DECLINED) => Err(Failed::Declined),
        _ => Err(Failed::Refused(format!("{}: {status}", command[0]))),
    }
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
}
