//! Platform-specific peer-credentials capture for UDS connections.
//!
//! Called once per accepted connection from `serve_uds`. Returns `None` when
//! the kernel can't tell us anything about the peer (test sockets, mocked
//! streams, exotic kernel configs); the caller treats `None` the same as
//! "anonymous request."
//!
//! ## macOS
//! - `getpeereid(fd, &uid, &gid)` — POSIX, gives uid + gid.
//! - `getsockopt(SOL_LOCAL, LOCAL_PEERPID)` — Apple-specific, gives pid.
//! - `proc_pidpath(pid, buf, buflen)` — gives the executable path.
//!
//! ## Linux
//! - `getsockopt(SOL_SOCKET, SO_PEERCRED)` — fills a `ucred` struct with
//!   pid + uid + gid in one syscall.
//! - `/proc/<pid>/exe` is a symlink to the executable; we read it via
//!   `std::fs::read_link`.

use spendwall_core::{resolve_label, PeerInfo};
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use tokio::net::UnixStream;

/// Capture peer creds from `stream` and resolve a human label using the
/// curated table plus any user `overrides` (substring → label). Failures
/// at any step degrade gracefully: a missing exe-path or unresolved label
/// is recorded as `None`, not as "anonymous" — the rest of the info we
/// have is still useful for debugging and for caps that scope on `uid`
/// or `pid` (future axes).
pub fn capture(stream: &UnixStream, overrides: &HashMap<String, String>) -> Option<PeerInfo> {
    let raw = capture_raw(stream)?;
    let app_label = raw
        .exe_path
        .as_deref()
        .and_then(|p| resolve_label(p, overrides));
    Some(PeerInfo { app_label, ..raw })
}

/// Lower-level capture that fills `pid`, `uid`, `exe_path` but not
/// `app_label`. Split out so tests can verify the OS layer independently
/// of the resolver.
fn capture_raw(stream: &UnixStream) -> Option<PeerInfo> {
    let fd = stream.as_raw_fd();
    capture_raw_from_fd(fd)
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
    let n = unsafe {
        libc::proc_pidpath(
            pid,
            buf.as_mut_ptr() as *mut libc::c_void,
            buf.len() as u32,
        )
    };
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

    Some(PeerInfo {
        pid: cred.pid,
        uid: cred.uid,
        exe_path,
        app_label: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    /// End-to-end smoke test: a Tokio UnixListener accepts a connection
    /// from the same process; capture should return *our own* PID and the
    /// test runner's executable path. We don't assert on the path content
    /// because it varies across runners (cargo nextest binary, IDE test
    /// runner, etc.) — the contract we're testing is "capture succeeded
    /// and returned non-zero PID equal to our own."
    #[tokio::test]
    async fn capture_succeeds_for_self_connection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer-test.sock");
        let listener = UnixListener::bind(&path).unwrap();

        let path_clone = path.clone();
        let connect = tokio::spawn(async move {
            UnixStream::connect(&path_clone).await.unwrap()
        });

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
