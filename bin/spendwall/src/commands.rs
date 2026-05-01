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
    write_if_absent(&dir.join("caps.toml"), "# array of [[cap]] entries — see docs\n")?;
    write_if_absent(&dir.join("agents.toml"), "# array of [[agent]] entries — see docs\n")?;
    write_if_absent(&dir.join("alerts.toml"), "# array of [[channel]] entries — see docs\n")?;
    // auth.toml is mode 0600 and contains a fresh swk_<base64url> bearer.
    let auth_path = dir.join("auth.toml");
    if !auth_path.exists() {
        let token = spendwall_daemon::auth_init::fresh_bearer_token();
        let body = spendwall_daemon::auth_init::default_auth_toml(&token);
        spendwall_daemon::auth_init::write_with_mode(&auth_path, &body, 0o600)?;
    }
    write_if_absent(&dir.join("pricing.toml"), crate::default_pricing::DEFAULT_PRICING_TOML)?;

    println!("Initialized {}", dir.display());
    Ok(())
}

fn write_if_absent(path: &std::path::Path, content: &str) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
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
        .arg("--config-dir")
        .arg(&dir)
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
    unsafe {
        libc::kill(pid as i32, libc::SIGTERM);
    }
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
fn pid_alive(_pid: u32) -> bool {
    false
}
#[derive(Debug, serde::Serialize)]
pub struct StatusReport {
    pub status: String,
    pub port: Option<u16>,
    pub pid: Option<u32>,
}

pub fn status_inner(dir: &str) -> Result<StatusReport> {
    let dir = expand(dir);
    let cfg_path = dir.join("config.toml");
    let port = if cfg_path.exists() {
        Some(
            spendwall_config::Config::load_from_path(&cfg_path)
                .map(|c| c.listeners.panel.port)
                .unwrap_or(4747),
        )
    } else {
        None
    };

    let pid_path = dir.join("spendwall.pid");
    let pid = std::fs::read_to_string(&pid_path)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .filter(|p: &u32| pid_alive(*p));

    let online = if let Some(p) = port {
        std::net::TcpStream::connect_timeout(
            &format!("127.0.0.1:{p}").parse().unwrap(),
            std::time::Duration::from_millis(200),
        )
        .is_ok()
    } else {
        false
    };

    Ok(StatusReport { status: if online { "online".into() } else { "offline".into() }, port, pid })
}

pub fn status(dir: &str) -> Result<()> {
    let r = status_inner(dir)?;
    println!("{}", serde_json::to_string_pretty(&r)?);
    Ok(())
}
pub fn panel_inner(dir: &str) -> Result<String> {
    let dir = expand(dir);
    let cfg_path = dir.join("config.toml");
    let cfg = if cfg_path.exists() {
        spendwall_config::Config::load_from_path(&cfg_path)?
    } else {
        spendwall_config::Config::default()
    };
    Ok(format!("http://{}:{}", cfg.listeners.panel.bind, cfg.listeners.panel.port))
}

pub fn panel(dir: &str, no_open: bool) -> Result<()> {
    let url = panel_inner(dir)?;
    println!("{url}");
    if !no_open {
        let _ = open::that(&url);
    }
    Ok(())
}
pub fn doctor_inner(dir: &str) -> Result<String> {
    let dir_p = expand(dir);
    let mut out = String::new();
    out.push_str(&format!("# Spendwall doctor — {}\n\n", dir_p.display()));
    for f in ["config.toml", "caps.toml", "agents.toml", "alerts.toml", "auth.toml"] {
        let path = dir_p.join(f);
        let status = if path.exists() { "ok" } else { "missing" };
        out.push_str(&format!("- {f}: {status}\n"));
    }
    let st = status_inner(dir)?;
    out.push_str(&format!("- daemon: {}\n", st.status));
    if let Some(p) = st.pid {
        out.push_str(&format!("- pid:    {p}\n"));
    }
    if let Some(p) = st.port {
        out.push_str(&format!("- port:   {p}\n"));
    }
    Ok(out)
}

pub fn doctor(dir: &str) -> Result<()> {
    let report = doctor_inner(dir)?;
    println!("{report}");
    Ok(())
}
