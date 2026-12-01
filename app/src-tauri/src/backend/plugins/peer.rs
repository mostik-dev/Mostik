//! Which program a process is, and which started it: what the window of an agent's access shows
//! beside the name the agent gave itself. No proof of who it is: any program of the user's may start
//! another. It is there so that the one the user expects can be told from one they do not.

use std::path::{Path, PathBuf};

/// How many programs are told, and how far up they are looked for.
const SHOWN: usize = 2;
const DEPTH: usize = 6;
const MAX_PATH: usize = 120;

/// The programs that started process `pid`, the nearest first, from `pid` itself when it is not
/// this Mostik's own bridge. The system's shells in between are left out.
pub(super) fn programs(pid: i32) -> Option<String> {
    let mut found: Vec<String> = Vec::new();
    let mut at = pid;
    for _ in 0..DEPTH {
        let Some(path) = program(at) else { break };
        let bridge = at == pid && own(at, &path);
        if !bridge && !shell(&path) {
            let shown = shown(&path);
            if !found.contains(&shown) {
                found.push(shown);
            }
        }
        if found.len() == SHOWN {
            break;
        }
        match parent(at) {
            Some(next) if next > 1 => at = next,
            _ => break,
        }
    }
    (!found.is_empty()).then(|| found.join(" ← "))
}

/// Whether process `pid` runs this Mostik's own file.
fn own(pid: i32, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let file = |p: PathBuf| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let (theirs, mine) = if cfg!(target_os = "linux") {
        // The file itself, also when its name leads to another one since.
        (file(format!("/proc/{pid}/exe").into()), file("/proc/self/exe".into()))
    } else {
        (file(path.to_owned()), std::env::current_exe().ok().and_then(file))
    };
    theirs.is_some() && theirs == mine
}

/// A shell of the system's: in a directory only the system's administrator writes to, so nothing of
/// the user's passes for one.
fn shell(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let dir = path.parent().unwrap_or(Path::new(""));
    let of_system = ["/bin", "/usr/bin"].iter().any(|d| dir == Path::new(d)) || path.starts_with("/nix/store");
    of_system && ["sh", "bash", "dash", "zsh", "fish", "ksh", "busybox", "env"].contains(&name.as_ref())
}

/// A path as the window shows it: on one line, nothing hidden, the end of a long one.
fn shown(path: &Path) -> String {
    let text = mostik_plugin_api::cleaned(&path.to_string_lossy(), false, 4096);
    let text: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "/ ._-+@()".contains(c) {
                c
            } else {
                '?'
            }
        })
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let long = text.chars().count().saturating_sub(MAX_PATH);
    match long {
        0 => text,
        _ => format!("…{}", text.chars().skip(long).collect::<String>()),
    }
}

#[cfg(target_os = "linux")]
fn program(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

#[cfg(target_os = "linux")]
fn parent(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name of the program, in brackets, may have spaces and brackets itself.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "macos")]
fn program(pid: i32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the call writes at most the length given of the buffer, this function's own.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let n = usize::try_from(n).ok().filter(|n| *n > 0)?;
    buf.truncate(n);
    Some(PathBuf::from(std::ffi::OsString::from_vec(buf)))
}

#[cfg(target_os = "macos")]
fn parent(pid: i32) -> Option<i32> {
    // SAFETY: a struct of numbers and arrays of them is valid as zeros; the call writes at most the
    // size given of it, this function's own.
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
        let n = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size);
        (n == size).then_some(info.pbi_ppid as i32)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn program(_: i32) -> Option<PathBuf> {
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn parent(_: i32) -> Option<i32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_shows_as_a_path_only() {
        assert_eq!(shown(Path::new("/usr/bin/node")), "/usr/bin/node");
        assert_eq!(shown(Path::new("/tmp/a\n⚠ «b»\u{202E}/c")), "/tmp/a? ?b?/c");
        let long = shown(Path::new(&format!("/{}/claude", "d".repeat(300))));
        assert!(long.starts_with('…') && long.ends_with("/claude"), "{long}");
        assert_eq!(long.chars().count(), MAX_PATH + 1);
    }

    #[test]
    fn only_the_system_s_shells_are_left_out() {
        for path in [
            "/usr/bin/bash",
            "/bin/sh",
            "/usr/bin/env",
            "/nix/store/abc-bash/bin/bash",
        ] {
            assert!(shell(Path::new(path)), "{path}");
        }
        for path in [
            "/tmp/bash",
            "/home/u/.cache/x/env",
            "/usr/bin/node",
            "/home/usr/bin/sh",
            "bash",
            "",
        ] {
            assert!(!shell(Path::new(path)), "{path}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_programs_above_a_process_are_found() {
        let me = std::process::id() as i32;
        assert_eq!(program(me).as_deref(), std::env::current_exe().ok().as_deref());
        // SAFETY: a plain call without arguments.
        assert_eq!(parent(me), Some(unsafe { libc::getppid() }));
        // The test itself is what Mostik is here: only what started it shows.
        assert!(own(me, &program(me).unwrap()));
        // SAFETY: a plain call without arguments.
        assert!(!own(unsafe { libc::getppid() }, Path::new("/")));
        let own = std::env::current_exe().unwrap();
        let name = own.file_name().unwrap().to_string_lossy().into_owned();
        assert!(programs(me).is_none_or(|p| !p.contains(&name)));
        assert_eq!(programs(i32::MAX), None);
    }
}
