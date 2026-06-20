//! Platform-specific peer-process capture for the local IPC connection.
//!
//! Called once per accepted connection from `serve_uds`. Returns `None` when
//! the OS can't tell us anything about the peer (test sockets, mocked streams,
//! exotic configs); the caller treats `None` the same as an anonymous request.
//!
//! ## macOS
//! - `getpeereid(fd, &uid, &gid)` — POSIX, gives uid + gid.
//! - `getsockopt(SOL_LOCAL, LOCAL_PEERPID)` — Apple-specific, gives pid.
//! - `proc_pidpath(pid, …)` — gives the executable path.
//!
//! ## Linux
//! - `getsockopt(SOL_SOCKET, SO_PEERCRED)` — pid + uid + gid in one syscall.
//! - `/proc/<pid>/exe` symlink → executable path.
//!
//! ## Windows
//! - `GetNamedPipeClientProcessId(handle, &pid)` — the connected client's pid.
//! - `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` +
//!   `QueryFullProcessImageNameW` — the client's exe path. There is no uid
//!   concept; `uid` is reported as `0`.

use spendwall_core::{resolve_label, PeerInfo};
use std::collections::HashMap;

/// Attach a resolved human label to a raw capture, consulting user `overrides`
/// (substring → label) then the curated table. A missing exe-path or unresolved
/// label is recorded as `None`, not as "anonymous".
fn finish(raw: PeerInfo, overrides: &HashMap<String, String>) -> PeerInfo {
    let app_label = raw.exe_path.as_deref().and_then(|p| resolve_label(p, overrides));
    PeerInfo { app_label, ..raw }
}

#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use tokio::net::UnixStream;

/// Capture peer creds from a Unix-domain `stream` and resolve a label.
#[cfg(unix)]
pub fn capture(stream: &UnixStream, overrides: &HashMap<String, String>) -> Option<PeerInfo> {
    Some(finish(capture_raw_from_fd(stream.as_raw_fd())?, overrides))
}

#[cfg(target_os = "macos")]
fn capture_raw_from_fd(fd: i32) -> Option<PeerInfo> {
    // Step 1: uid via getpeereid.
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    let r = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) };
    if r != 0 {
        return None;
    }

    // Step 2: pid via LOCAL_PEERPID. macOS-specific socket option; defined
    // in <sys/un.h>. The `libc` crate exposes both constants.
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            &mut pid as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    if r != 0 {
        return None;
    }

    // Step 3: executable path via proc_pidpath. Buffer sized to
    // PROC_PIDPATHINFO_MAXSIZE (4096) per Apple's libproc.h.
    let exe_path = exe_path_macos(pid);

    Some(PeerInfo { pid, uid, exe_path, app_label: None })
}

#[cfg(target_os = "macos")]
fn exe_path_macos(pid: libc::pid_t) -> Option<String> {
    const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;
    let mut buf: Vec<u8> = vec![0; PROC_PIDPATHINFO_MAXSIZE];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut libc::c_void, buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    String::from_utf8(buf).ok()
}

#[cfg(target_os = "linux")]
fn capture_raw_from_fd(fd: i32) -> Option<PeerInfo> {
    // SO_PEERCRED gives us pid + uid + gid in a single struct.
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    if r != 0 {
        return None;
    }

    let exe_path = std::fs::read_link(format!("/proc/{}/exe", cred.pid))
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok());

    Some(PeerInfo { pid: cred.pid, uid: cred.uid, exe_path, app_label: None })
}

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeServer;

/// Capture peer info from a connected named-pipe `stream` and resolve a label.
#[cfg(windows)]
pub fn capture(stream: &NamedPipeServer, overrides: &HashMap<String, String>) -> Option<PeerInfo> {
    Some(finish(capture_raw_from_handle(stream.as_raw_handle())?, overrides))
}

#[cfg(windows)]
fn capture_raw_from_handle(handle: std::os::windows::io::RawHandle) -> Option<PeerInfo> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;

    let h = handle as HANDLE;
    let mut pid: u32 = 0;
    // SAFETY: `h` is the live server pipe handle owned by the NamedPipeServer.
    if unsafe { GetNamedPipeClientProcessId(h, &mut pid) } == 0 {
        return None;
    }
    let exe_path = exe_path_windows(pid);
    Some(PeerInfo { pid: pid as i32, uid: 0, exe_path, app_label: None })
}

#[cfg(windows)]
fn exe_path_windows(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: OpenProcess on a pid; the handle (if any) is closed below.
    let proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if proc.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 32768]; // max extended NT path length
    let mut len = buf.len() as u32;
    // dwFlags = 0 → Win32 path format.
    let ok = unsafe { QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(proc) };
    if ok == 0 {
        return None;
    }
    buf.truncate(len as usize);
    Some(String::from_utf16_lossy(&buf))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    /// End-to-end smoke test: a Tokio UnixListener accepts a connection from the
    /// same process; capture should return our own PID and uid.
    #[tokio::test]
    async fn capture_succeeds_for_self_connection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer-test.sock");
        let listener = UnixListener::bind(&path).unwrap();

        let path_clone = path.clone();
        let connect = tokio::spawn(async move { UnixStream::connect(&path_clone).await.unwrap() });

        let (server_side, _addr) = listener.accept().await.unwrap();
        let _client_side = connect.await.unwrap();

        let info = capture(&server_side, &HashMap::new());
        let info = info.expect("peer-cred capture should succeed for self-connection");
        assert_eq!(info.pid, std::process::id() as i32);
        // exe_path may or may not resolve depending on test runner perms;
        // both are acceptable. uid should equal our own.
        assert_eq!(info.uid, unsafe { libc::geteuid() });
    }
}
