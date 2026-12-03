//! Which program a process is, and which started it: what the window of an agent's access shows
//! beside the name the agent gave itself, both marked as not checked. No proof of who it is: any program
//! of the user's may start another or pass for one. It is there so that the one the user expects can be
//! told from one they do not.

use std::path::{Path, PathBuf};

#[cfg(windows)]
use crate::mcp::pipe::Handle;

/// How many programs are told, and how far up they are looked for.
const SHOWN: usize = 2;
const DEPTH: usize = 6;
const MAX_PATH: usize = 120;

/// The programs that started process `pid`, the nearest first, from `pid` itself when it is not
/// this Mostik's own bridge. The system's shells in between are left out.
pub(super) fn programs(pid: i32) -> Vec<String> {
    let parent = parents();
    let mut found: Vec<String> = Vec::new();
    let mut at = pid;
    for _ in 0..DEPTH {
        let Some(path) = program(at) else { break };
        let bridge = at == pid && own(at, &path);
        let between = shell(&path) && is_file(at, &path);
        if !bridge && !between {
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
    found
}

/// Whether process `pid` runs this Mostik's own file.
#[cfg(windows)]
fn own(_: i32, path: &Path) -> bool {
    let same = |a: &Path, b: &Path| a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase();
    std::env::current_exe().is_ok_and(|mine| same(&mine, path))
}

/// Whether process `pid` runs this Mostik's own file.
#[cfg(unix)]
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

/// A shell of the system's, or what stands between a program and its console: in a directory only the
/// system's administrator writes to, so nothing of the user's passes for one.
#[cfg(windows)]
fn shell(path: &Path) -> bool {
    let lower = |s: std::ffi::OsString| s.to_string_lossy().to_lowercase();
    let (Some(name), Some(dir)) = (path.file_name(), path.parent()) else {
        return false;
    };
    let dir = lower(dir.as_os_str().to_owned());
    let of_system = std::env::var_os("SystemRoot").map(lower).is_some_and(|root| {
        ["system32", "syswow64", "system32\\windowspowershell\\v1.0"]
            .iter()
            .any(|d| dir == format!("{root}\\{d}"))
    });
    let of_programs = std::env::var_os("ProgramFiles")
        .map(lower)
        .is_some_and(|p| dir.starts_with(&format!("{p}\\powershell\\")));
    (of_system || of_programs)
        && ["cmd.exe", "powershell.exe", "pwsh.exe", "conhost.exe"].contains(&lower(name.to_owned()).as_str())
}

/// A shell of the system's: in a directory only the system's administrator writes to, so nothing of
/// the user's passes for one.
#[cfg(unix)]
fn shell(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let dir = path.parent().unwrap_or(Path::new(""));
    let of_system = ["/bin", "/usr/bin"].iter().any(|d| dir == Path::new(d)) || path.starts_with("/nix/store");
    of_system && ["sh", "bash", "dash", "zsh", "fish", "ksh", "busybox", "env"].contains(&name.as_ref())
}

/// Whether process `pid` runs the file this Mostik sees at `path`: a process may have another one mounted
/// over it for itself.
#[cfg(target_os = "linux")]
fn is_file(pid: i32, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let file = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let theirs = file(Path::new(&format!("/proc/{pid}/exe")));
    theirs.is_some() && theirs == file(path)
}

#[cfg(not(target_os = "linux"))]
fn is_file(_: i32, _: &Path) -> bool {
    true
}

/// A path as the window shows it: on one line, nothing hidden, the end of a long one, the user's home as `~`.
fn shown(path: &Path) -> String {
    shown_from(path, home().as_deref())
}

/// The user's home, when it is a place of its own.
#[cfg(unix)]
fn home() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    (home.is_absolute() && home.parent().is_some()).then_some(home)
}

#[cfg(not(unix))]
fn home() -> Option<PathBuf> {
    None
}

/// See [`shown`]: `~` is not among the signs kept, so a path shows with it only from the home.
fn shown_from(path: &Path, home: Option<&Path>) -> String {
    let (start, path) = match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if !rest.as_os_str().is_empty() => ("~/", rest),
        _ => ("", path),
    };
    let text = mostik_plugin_api::cleaned(&path.to_string_lossy(), false, 4096);
    let text: String = start
        .chars()
        .chain(text.chars().map(|c| {
            if c.is_alphanumeric() || "/ ._-+@()".contains(c) || (cfg!(windows) && "\\:".contains(c)) {
                c
            } else {
                '?'
            }
        }))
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

#[cfg(unix)]
fn parents() -> impl Fn(i32) -> Option<i32> {
    parent
}

#[cfg(windows)]
fn program(pid: i32) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    let pid = u32::try_from(pid).ok()?;
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: the handle is closed once it is not needed; the call writes at most the length told of the
    // buffer, this function's own.
    unsafe {
        let process = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let name = windows::core::PWSTR(buf.as_mut_ptr());
        QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, name, &raw mut len).ok()?;
    }
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize])))
}

/// The process that started each, by one look at all of them: by its number, unless that is another's by
/// now, one that started later.
#[cfg(windows)]
fn parents() -> impl Fn(i32) -> Option<i32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    let mut all = std::collections::BTreeMap::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: the snapshot is closed once it is not needed; the calls fill the entry, this function's own,
    // whose size it says.
    unsafe {
        if let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let snapshot = Handle(snapshot);
            let mut more = Process32FirstW(snapshot.0, &raw mut entry).is_ok();
            while more {
                all.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                more = Process32NextW(snapshot.0, &raw mut entry).is_ok();
            }
        }
    }
    move |pid| {
        let pid = u32::try_from(pid).ok()?;
        let parent = all.get(&pid).copied().filter(|p| *p != pid)?;
        (started(parent)? <= started(pid)?).then_some(i32::try_from(parent).ok()?)
    }
}

/// When process `pid` started, as the system counts.
#[cfg(windows)]
fn started(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the handle is closed once it is not needed; the call fills this function's own times.
    unsafe {
        let process = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        GetProcessTimes(process.0, created, exited, kernel, user).ok()?;
    }
    Some(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_path_shows_as_a_path_only() {
        assert_eq!(shown(Path::new("/usr/bin/node")), "/usr/bin/node");
        assert_eq!(shown(Path::new("/tmp/a\n⚠ «b»\u{202E}/c")), "/tmp/a? ?b?/c");
        let long = shown(Path::new(&format!("/{}/claude", "d".repeat(300))));
        assert!(long.starts_with('…') && long.ends_with("/claude"), "{long}");
        assert_eq!(long.chars().count(), MAX_PATH + 1);
        let home = Some(Path::new("/home/u"));
        assert_eq!(
            shown_from(Path::new("/home/u/.local/bin/claude"), home),
            "~/.local/bin/claude"
        );
        assert_eq!(shown_from(Path::new("/home/user/x"), home), "/home/user/x");
        assert_eq!(shown_from(Path::new("/tmp/~/x"), home), "/tmp/?/x");
        assert_eq!(shown_from(Path::new("/home/u"), home), "/home/u");
        assert_eq!(shown_from(Path::new("/home/u/ x"), home), "~/ x");
    }

    #[cfg(windows)]
    #[test]
    fn the_programs_of_processes_are_found() {
        let me = std::process::id() as i32;
        let own = program(me).unwrap();
        assert_eq!(own.file_name(), std::env::current_exe().unwrap().file_name());
        assert!(parents()(me).is_some());
        assert!(program(i32::MAX).is_none() && parents()(i32::MAX).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn only_the_system_s_shells_are_left_out() {
        let root = std::env::var("SystemRoot").unwrap();
        for path in [
            r"System32\cmd.exe",
            r"system32\WindowsPowerShell\v1.0\powershell.exe",
            r"System32\conhost.exe",
        ] {
            assert!(shell(Path::new(&format!(r"{root}\{path}"))), "{path}");
        }
        for path in [r"C:\Temp\cmd.exe", r"C:\Users\a\node.exe", "cmd.exe", ""] {
            assert!(!shell(Path::new(path)), "{path}");
        }
        assert!(!shell(Path::new(&format!(r"{root}\System32\notepad.exe"))));
    }

    #[cfg(unix)]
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
        assert!(is_file(me, &program(me).unwrap()) && !is_file(me, Path::new("/usr/bin/env")));
        assert!(!is_file(i32::MAX, Path::new("/usr/bin/env")));
        // SAFETY: a plain call without arguments.
        assert!(!own(unsafe { libc::getppid() }, Path::new("/")));
        let own = std::env::current_exe().unwrap();
        let name = own.file_name().unwrap().to_string_lossy().into_owned();
        assert!(programs(me).iter().all(|p| !p.ends_with(&format!("/{name}"))));
        assert!(programs(i32::MAX).is_empty());
    }
}
