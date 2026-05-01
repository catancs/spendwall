use anyhow::Result;
use spendwall_config::Config;
use std::path::PathBuf;

fn expand(p: &str) -> PathBuf {
    PathBuf::from(shellexpand::tilde(p).into_owned())
}

pub fn version() -> Result<()> {
    println!("spendwall {}", env!("CARGO_PKG_VERSION"));
    Ok(())
}

pub fn init(dir: &str) -> Result<()> {
    let dir = expand(dir);
    std::fs::create_dir_all(&dir)?;

    write_if_absent(&dir.join("config.toml"), &toml::to_string(&Config::default())?)?;
    write_if_absent(&dir.join("caps.toml"),    "# array of [[cap]] entries — see docs\n")?;
    write_if_absent(&dir.join("agents.toml"),  "# array of [[agent]] entries — see docs\n")?;
    write_if_absent(&dir.join("alerts.toml"),  "# array of [[channel]] entries — see docs\n")?;
    write_if_absent(&dir.join("auth.toml"),    "# bearer tokens + session secret\n")?;

    println!("Initialized {}", dir.display());
    Ok(())
}

fn write_if_absent(path: &std::path::Path, content: &str) -> Result<()> {
    if path.exists() { return Ok(()); }
    std::fs::write(path, content)?;
    Ok(())
}

pub fn start(dir: &str) -> Result<()> {
    let dir = expand(dir);
    std::fs::create_dir_all(&dir)?;
    let pid_path = dir.join("spendwall.pid");
    if pid_path.exists() {
        if let Ok(pid_str) = std::fs::read_to_string(&pid_path) {
            if let Ok(pid) = pid_str.trim().parse::<u32>() {
                if pid_alive(pid) {
                    println!("spendwall-daemon already running (pid={pid})");
                    return Ok(());
                }
            }
        }
    }
    let exe = which::which("spendwall-daemon")
        .or_else(|_| std::env::current_exe().map(|p| p.parent().unwrap().join("spendwall-daemon")))?;
    let child = std::process::Command::new(exe)
        .arg("--config-dir").arg(&dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    std::fs::write(&pid_path, child.id().to_string())?;
    println!("spendwall-daemon started (pid={})", child.id());
    Ok(())
}

pub fn stop(dir: &str) -> Result<()> {
    let dir = expand(dir);
    let pid_path = dir.join("spendwall.pid");
    if !pid_path.exists() {
        println!("no daemon running");
        return Ok(());
    }
    let pid: u32 = std::fs::read_to_string(&pid_path)?.trim().parse()?;
    #[cfg(unix)]
    // SAFETY: kill(pid, SIGTERM) sends a normal termination signal; no
    // memory or thread invariants are involved.
    unsafe { libc::kill(pid as i32, libc::SIGTERM); }
    let _ = std::fs::remove_file(&pid_path);
    println!("sent SIGTERM to pid={pid}");
    Ok(())
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // SAFETY: kill(pid, 0) only checks delivery permission; no signal is sent.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}
#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool { false }
pub fn status(_dir: &str) -> Result<()> { unimplemented!("Task 41") }
pub fn panel(_dir: &str, _no_open: bool) -> Result<()> { unimplemented!("Task 42") }
pub fn doctor(_dir: &str) -> Result<()> { unimplemented!("Task 43") }
