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
