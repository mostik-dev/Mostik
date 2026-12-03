//! Where the running Mostik and the bridges meet on Windows: a named pipe of the user's alone. Names of
//! pipes are one space for all users, so each side looks whose process the other is.

use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_BUSY, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    GetLengthSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::core::{HSTRING, PWSTR};

/// How long a pipe whose places are all taken is tried again.
const BUSY: Duration = Duration::from_millis(50);
const BUSY_TRIES: u32 = 40;

/// The name of the pipe of the Mostik with data directory `data`.
pub fn name(data: &Path) -> String {
    // As one place, whatever the case it is written in.
    let place = data.to_string_lossy().to_lowercase();
    let hash = Sha256::digest(place.as_bytes());
    let hash: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!(r"\\.\pipe\{}-agents-{hash}", super::wire::IDENTIFIER)
}

/// A handle of this process, closed once it is not needed.
pub struct Handle(pub HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is this struct's own and closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// The user (the bytes of the SID) whose process `process` is.
fn user_of(process: HANDLE) -> windows::core::Result<Vec<u8>> {
    // SAFETY: the token is opened and closed here; the calls write into buffers of this function, of the
    // length told; the SID points into the buffer, which lives until it is copied.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &raw mut token)?;
        let token = Handle(token);
        let mut len = 0;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &raw mut len);
        // In words: what is read from it is aligned as a pointer.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        GetTokenInformation(token.0, TokenUser, Some(buf.as_mut_ptr().cast()), len, &raw mut len)?;
        let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let bytes = std::slice::from_raw_parts(sid.0.cast::<u8>(), GetLengthSid(sid) as usize);
        Ok(bytes.to_vec())
    }
}

/// The user of this process.
fn me() -> windows::core::Result<Vec<u8>> {
    // SAFETY: a call without arguments, whose handle needs no closing.
    user_of(unsafe { GetCurrentProcess() })
}

/// Whether process `pid` is one of this user's.
pub fn mine(pid: u32) -> bool {
    // SAFETY: the handle is closed once it is not needed.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
    let Ok(process) = process.map(Handle) else { return false };
    matches!((user_of(process.0), me()), (Ok(theirs), Ok(mine)) if theirs == mine)
}

/// The access to the pipe: all of it for this user, none for others.
struct Access(PSECURITY_DESCRIPTOR);

impl Access {
    fn of_me() -> windows::core::Result<Self> {
        let mut sid = me()?;
        // SAFETY: the SID is this function's own; the strings the calls make are freed, the descriptor
        // when `Access` is dropped.
        unsafe {
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(PSID(sid.as_mut_ptr().cast()), &raw mut text)?;
            // The owner by name: an object an elevated process makes is the administrators' otherwise.
            let sddl = text.to_string().map(|sid| format!("O:{sid}D:P(A;;GA;;;{sid})"));
            LocalFree(Some(HLOCAL(text.0.cast())));
            let sddl = HSTRING::from(sddl.map_err(|_| windows::core::Error::empty())?);
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &raw mut descriptor, None)?;
            Ok(Self(descriptor))
        }
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        // SAFETY: the descriptor was allocated for this struct and is freed once.
        unsafe {
            LocalFree(Some(HLOCAL(self.0.0)));
        }
    }
}

/// A place of pipe `name` for one bridge. The `first` one fails where somebody has a pipe of that name.
pub fn create(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let access = Access::of_me().map_err(io::Error::other)?;
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: access.0.0,
        bInheritHandle: false.into(),
    };
    let mut options = ServerOptions::new();
    options.first_pipe_instance(first).reject_remote_clients(true);
    // SAFETY: the attributes and the descriptor they point to live until the call is over.
    unsafe { options.create_with_security_attributes_raw(name, (&raw mut attributes).cast()) }
}

/// The process at the other end of a place.
pub fn client(pipe: &NamedPipeServer) -> Option<u32> {
    let mut pid = 0;
    // SAFETY: the handle is the pipe's, which lives through the call; the number is this function's own.
    unsafe { GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &raw mut pid) }.ok()?;
    Some(pid)
}

/// Connects to pipe `name`, when a process of this user's has it.
pub async fn connect(name: &str) -> Option<NamedPipeClient> {
    let mut tries = 0;
    let pipe = loop {
        match ClientOptions::new().open(name) {
            Ok(pipe) => break pipe,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && tries < BUSY_TRIES => {
                tries += 1;
                tokio::time::sleep(BUSY).await;
            }
            Err(_) => return None,
        }
    };
    let mut pid = 0;
    // SAFETY: the handle is the pipe's, which lives through the call; the number is this function's own.
    unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &raw mut pid) }.ok()?;
    // The pipe itself too: the process that made it may be gone, and its number another's now.
    (mine(pid) && owned(&pipe)).then_some(pipe)
}

/// Whether the pipe is an object of this user's.
fn owned(pipe: &NamedPipeClient) -> bool {
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the handle is the pipe's, which lives through the call; the owner points into the descriptor,
    // which is freed once the owner's bytes are copied.
    unsafe {
        let got = GetSecurityInfo(
            HANDLE(pipe.as_raw_handle()),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&raw mut owner),
            None,
            None,
            None,
            Some(&raw mut descriptor),
        );
        if got.is_err() || owner.0.is_null() {
            return false;
        }
        let bytes = std::slice::from_raw_parts(owner.0.cast::<u8>(), GetLengthSid(owner) as usize).to_vec();
        LocalFree(Some(HLOCAL(descriptor.0)));
        me().is_ok_and(|mine| mine == bytes)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[test]
    fn each_data_directory_has_its_pipe() {
        let a = name(Path::new(r"C:\Users\a\AppData\Roaming\dev.mostik.client"));
        assert_eq!(a, name(Path::new(r"c:\users\A\appdata\roaming\DEV.mostik.client")));
        assert_ne!(a, name(Path::new(r"C:\Users\b\AppData\Roaming\dev.mostik.client")));
        assert!(a.starts_with(r"\\.\pipe\dev.mostik.client-agents-"));
    }

    #[tokio::test]
    async fn the_user_s_own_processes_meet_on_the_pipe() {
        let name = name(Path::new(&format!(r"C:\test\{}", std::process::id())));
        assert!(connect(&name).await.is_none());
        let mut server = create(&name, true).unwrap();
        // Nobody has another pipe of the name.
        assert!(create(&name, true).is_err());
        let client_side = tokio::spawn(async move {
            let mut pipe = connect(&name).await.expect("connects");
            pipe.write_all(b"hello\n").await.unwrap();
            let mut buf = [0u8; 2];
            pipe.read_exact(&mut buf).await.unwrap();
            buf
        });
        server.connect().await.unwrap();
        let pid = client(&server).unwrap();
        assert_eq!(pid, std::process::id());
        assert!(mine(pid));
        let mut buf = [0u8; 6];
        server.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hello\n");
        server.write_all(b"ok").await.unwrap();
        assert_eq!(&client_side.await.unwrap(), b"ok");
    }
}
