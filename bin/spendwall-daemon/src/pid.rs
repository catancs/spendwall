use std::path::Path;

pub fn write_pid(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, std::process::id().to_string())
}

pub fn read_pid(path: &Path) -> std::io::Result<u32> {
    let s = std::fs::read_to_string(path)?;
    s.trim().parse().map_err(|e| std::io::Error::other(format!("invalid pid: {e}")))
}

pub fn already_running(path: &Path) -> bool {
    let pid = match read_pid(path) {
        Ok(p) => p,
        Err(_) => return false,
    };
    pid_alive(pid)
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // SAFETY: kill(2) with sig=0 only checks delivery permission; no signal is sent.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // ponytail: GetExitCodeProcess returns STILL_ACTIVE (259) for a live
    // process; a process that genuinely exited with code 259 would read as
    // alive. Acceptable — this is the *advisory* PID check (status display);
    // the singleton's correctness rests on the named mutex below, not here.
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: OpenProcess on a pid; the handle (if any) is closed before return.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return false;
    }
    let mut code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(h, &mut code) };
    unsafe { CloseHandle(h) };
    ok != 0 && code == STILL_ACTIVE
}

#[cfg(not(any(unix, windows)))]
fn pid_alive(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
use std::os::unix::io::AsRawFd;

/// Holds the daemon's exclusive singleton lock. Keep it alive for the whole
/// daemon lifetime — dropping it (or any process exit, including a crash)
/// releases the lock, so "lock held" always means "daemon alive".
///
/// Unix: an exclusive `flock` on the PID file. Windows: an open handle to a
/// named mutex — the kernel destroys the named object when the last handle
/// closes (even on crash), so the object's existence ⇒ a live daemon.
pub struct SingletonGuard {
    #[cfg(unix)]
    _file: std::fs::File,
    #[cfg(windows)]
    _mutex: OwnedHandle,
}

pub enum Acquire {
    /// We are the daemon: lock held, our PID written into the file.
    Acquired(SingletonGuard),
    /// Another live daemon holds the lock. PID is advisory (file content).
    AlreadyRunning(Option<u32>),
}

/// Take an exclusive non-blocking `flock` on `<dir>/spendwall.pid`.
///
/// flock(2) locks attach to the open file description and are released by the
/// kernel on process exit — unlike PID-content heuristics, a held lock can
/// never go stale. The file content (our PID) is advisory: it feeds the
/// "already running (pid N)" message and `spendwall status`.
#[cfg(unix)]
pub fn acquire(dir: &Path) -> std::io::Result<Acquire> {
    use std::io::{Seek, SeekFrom, Write};
    let pid_path = dir.join("spendwall.pid");
    let mut file =
        std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&pid_path)?;
    // SAFETY: flock(2) on an fd we own; advisory lock, no memory invariants.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
            return Ok(Acquire::AlreadyRunning(read_pid(&pid_path).ok()));
        }
        return Err(err);
    }
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    write!(file, "{}", std::process::id())?;
    file.flush()?;
    Ok(Acquire::Acquired(SingletonGuard { _file: file }))
}

/// Windows singleton via a per-config-dir named mutex.
///
/// `CreateMutexW` atomically creates-or-opens the named object and reports
/// `ERROR_ALREADY_EXISTS` to every caller after the first. The object lives
/// only while at least one handle is open; the kernel closes our handle on
/// process exit (crash included), so a freshly-seen `ERROR_ALREADY_EXISTS`
/// means a *live* peer daemon — the lock can never go stale. The name is
/// keyed on the config dir so two daemons on different dirs stay independent,
/// mirroring the per-dir Unix flock. The PID file is advisory only.
#[cfg(windows)]
pub fn acquire(dir: &Path) -> std::io::Result<Acquire> {
    use std::hash::{Hash, Hasher};
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let pid_path = dir.join("spendwall.pid");
    let mut h = std::collections::hash_map::DefaultHasher::new();
    dir.hash(&mut h);
    // `Local\` = per-session namespace; sufficient for a per-user daemon.
    let name = format!("Local\\spendwall-singleton-{:016x}", h.finish());
    let wname: Vec<u16> = std::ffi::OsStr::new(&name).encode_wide().chain(std::iter::once(0)).collect();

    // SAFETY: CreateMutexW with a NUL-terminated name and no security attrs;
    // bInitialOwner=0 (we rely on handle existence, not ownership). The handle
    // is owned and freed by `OwnedHandle`/`CloseHandle`.
    let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, wname.as_ptr()) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already {
        unsafe { CloseHandle(handle) };
        return Ok(Acquire::AlreadyRunning(read_pid(&pid_path).ok()));
    }
    write_pid(&pid_path)?;
    Ok(Acquire::Acquired(SingletonGuard { _mutex: OwnedHandle(handle) }))
}

#[cfg(not(any(unix, windows)))]
pub fn acquire(dir: &Path) -> std::io::Result<Acquire> {
    // No singleton primitive on this platform; behave like a write-only PID file.
    let pid_path = dir.join("spendwall.pid");
    write_pid(&pid_path)?;
    Ok(Acquire::Acquired(SingletonGuard {}))
}

/// Owns a Win32 handle, closing it on drop (which, for our named mutex, may
/// destroy the object and release the singleton).
#[cfg(windows)]
struct OwnedHandle(windows_sys::Win32::Foundation::HANDLE);

// The handle is an opaque kernel object pointer we exclusively own; safe to
// move across threads (the guard is held by the async daemon runtime).
#[cfg(windows)]
unsafe impl Send for OwnedHandle {}
#[cfg(windows)]
unsafe impl Sync for OwnedHandle {}

#[cfg(windows)]
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was returned by CreateMutexW and not yet closed.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}
