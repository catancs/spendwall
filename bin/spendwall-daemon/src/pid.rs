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

#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
use std::os::unix::io::AsRawFd;

/// Holds the daemon's exclusive lock on the PID file. Keep it alive for the
/// whole daemon lifetime — dropping it (or any process exit, including a
/// crash) releases the lock, so "lock held" always means "daemon alive".
pub struct SingletonGuard {
    _file: std::fs::File,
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

/// Non-unix fallback: no flock available. Windows singleton semantics (named
/// mutex) are a future sub-project; until then behave like the old write-only
/// path so the crate still builds.
#[cfg(not(unix))]
pub fn acquire(dir: &Path) -> std::io::Result<Acquire> {
    let pid_path = dir.join("spendwall.pid");
    write_pid(&pid_path)?;
    Ok(Acquire::Acquired(SingletonGuard { _file: std::fs::File::open(&pid_path)? }))
}
