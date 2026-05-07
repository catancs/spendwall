use anyhow::Result;
use spendwall_config::Config;
use std::path::PathBuf;

/// Example caps.toml seeded by `spendwall init`. Disabled by default
/// (`limit_cents = -1` would parse but evaluate-time treats negative limits
/// as "always blocked", so we instead ship one commented-out daily-spend
/// example and one alert example so the file is self-documenting on disk).
/// Operators uncomment + edit, then send SIGHUP / let the watcher reload.
const DEFAULT_CAPS_TOML: &str = r#"# Spendwall caps. Each [[cap]] is enforced by the policy engine on every
# request. `scope` is optional — omit it for an org-wide cap that matches
# everything. `period` accepts humanized durations: 1h, 1d, 7d, 30d.
# `action` is one of: alert, block, require_approval.
#
# Uncomment to enable. The daemon hot-reloads this file on save.

# [[cap]]
# id = "daily-org"
# period = "1d"
# limit_cents = 5000          # $50/day across all agents
# action = "block"

# [[cap]]
# id = "soft-warn-anthropic"
# period = "1h"
# limit_cents = 200           # $2/hour Anthropic
# action = "alert"
# alert_channels = ["slack-default"]
#
# [cap.scope]
# provider = "anthropic"
"#;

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
    write_if_absent(&dir.join("caps.toml"), DEFAULT_CAPS_TOML)?;
    write_if_absent(&dir.join("agents.toml"), "# reserved for future agent allow-list / metadata\n")?;
    write_if_absent(&dir.join("alerts.toml"), "# alert transports live in `config.toml [alerts]`\n")?;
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

pub fn start(dir: &str, foreground: bool) -> Result<()> {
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
    if foreground {
        // Replace the current process with the daemon so logs go straight to
        // the operator's terminal and Ctrl-C terminates the whole thing
        // cleanly. We `status(0)` immediately after `exec` if it returns —
        // exec only returns on error.
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--config-dir").arg(&dir);
        // Best-effort PID file: we write our own pid since exec keeps it.
        // Cleanup happens in `stop`.
        std::fs::write(&pid_path, std::process::id().to_string())?;
        println!("spendwall-daemon starting in foreground (Ctrl-C to stop)");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // exec() never returns on success.
            let err = cmd.exec();
            return Err(anyhow::anyhow!("exec spendwall-daemon: {err}"));
        }
        #[cfg(not(unix))]
        {
            let status = cmd.status()?;
            std::process::exit(status.code().unwrap_or(0));
        }
    }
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

    // 0600 mode check on auth.toml — a wider mode means any local user can
    // read the bearer token.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let auth_path = dir_p.join("auth.toml");
        if auth_path.exists() {
            let mode = std::fs::metadata(&auth_path)?.permissions().mode() & 0o777;
            if mode == 0o600 {
                out.push_str("- auth.toml mode: 0600 (ok)\n");
            } else {
                out.push_str(&format!("- auth.toml mode: {:o} (warn — expected 0600)\n", mode));
            }
        }
    }

    let st = status_inner(dir)?;
    out.push_str(&format!("- daemon: {}\n", st.status));
    if let Some(p) = st.pid {
        out.push_str(&format!("- pid:    {p}\n"));
    }
    if let Some(p) = st.port {
        out.push_str(&format!("- port:   {p}\n"));
    }

    // Load config so we know where proxy + UDS live. If config is missing or
    // unparseable we fall back to defaults — doctor is diagnostic, not fatal.
    let cfg_path = dir_p.join("config.toml");
    let cfg = if cfg_path.exists() {
        spendwall_config::Config::load_from_path(&cfg_path).unwrap_or_default()
    } else {
        spendwall_config::Config::default()
    };

    out.push_str("\n## proxy\n");
    let proxy_addr = format!("127.0.0.1:{}", cfg.listeners.proxy.port);
    match proxy_addr.parse() {
        Ok(addr) => {
            match std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(200)) {
                Ok(_) => out.push_str(&format!("- {proxy_addr}: online (ok)\n")),
                Err(_) => out.push_str(&format!("- {proxy_addr}: offline\n")),
            }
        }
        Err(e) => out.push_str(&format!("- {proxy_addr}: error ({e})\n")),
    }

    out.push_str("\n## sdk_uds\n");
    let sock = shellexpand::tilde(&cfg.listeners.sdk_uds.path).into_owned();
    let sock_path = std::path::Path::new(&sock);
    if sock_path.exists() {
        out.push_str(&format!("- `{sock}`: present\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = std::fs::metadata(sock_path) {
                let mode = meta.permissions().mode() & 0o777;
                if mode == 0o600 {
                    out.push_str("- mode: 0600 (ok)\n");
                } else {
                    out.push_str(&format!("- mode: {:o} (warn — expected 0600)\n", mode));
                }
            }
        }
    } else {
        out.push_str(&format!("- `{sock}`: offline (socket missing)\n"));
    }

    Ok(out)
}

pub fn doctor(dir: &str) -> Result<()> {
    let report = doctor_inner(dir)?;
    println!("{report}");
    Ok(())
}
