use crate::cli::{CapsAction, KeyAction, SessionAction, UserAction};
use anyhow::Result;
use spendwall_config::Config;
use std::path::PathBuf;

/// Example labels.toml seeded by `spendwall init`. Maps exec-path
/// substrings to human labels for per-app attribution. The daemon's
/// curated table covers ~30 common apps (Cursor, Claude Desktop, VS
/// Code, JetBrains, etc.) without any override; this file exists for
/// the long tail (in-house tooling, MCP servers, custom CLIs).
const DEFAULT_LABELS_TOML: &str = r#"# Spendwall app-label overrides. Maps a substring of the calling
# process's executable path to a human label that shows up in
# `spendwall ls --by app` and lets you write `[[cap]]` rules with
# `scope.app = "Custom Label"`. Substring match is case-sensitive
# and consulted BEFORE the daemon's curated table.
#
# Loaded at daemon startup; not hot-reloaded today (restart needed
# for changes to take effect).
#
# Examples — uncomment and adjust:
# "/usr/local/bin/research-agent" = "Research Bot"
# "node-mcp-server"               = "MCP server (custom)"
# "/Applications/MyTool.app"      = "My Internal Tool"
"#;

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

/// Example gateway.toml seeded by `spendwall init`. Fully commented out, so the
/// gateway is INERT by default (every request takes the normal single-upstream
/// path) until an operator defines a pool + rule. The daemon hot-reloads it.
const DEFAULT_GATEWAY_TOML: &str = r#"# Spendwall multi-provider gateway. INERT by default — with no [[pool]] and no
# [[rule]] below, every request uses the normal single upstream from config.toml.
# The daemon hot-reloads this file on save.
#
# A pool groups redundant upstreams of ONE wire format (anthropic | openai).
# Routing is same-format only (no Anthropic<->OpenAI translation): the gateway
# only picks WHICH upstream within the dialect the client already used.
#
# Uncomment + edit to enable. Full reference: docs/gateway.md.

# [[pool]]
# name  = "anthropic-prod"
# wire  = "anthropic"
# cache = false                 # opt-in in-memory response cache (see [cache])
#
#   [[pool.member]]
#   base_url = "https://api.anthropic.com"
#   weight   = 3                # weighted load-balancing weight (default 1)
#
#   [[pool.member]]
#   base_url = "https://my-mirror.internal"
#   weight   = 1
#   headers  = { "x-api-key" = "sk-ant-mirror-..." }   # per-member overrides
#
#   [pool.health]
#   active         = true       # background liveness probing
#   probe_path     = "/v1/models"
#   interval_secs  = 30
#   fail_threshold = 3
#   open_secs      = 60

# Rules are first-match-wins, top to bottom. An empty match = {} is catch-all.
# [[rule]]
# match = { model = "claude-*", tag = { env = "prod" } }
# pool  = "anthropic-prod"

# [cache]                       # global sizing; only pools with cache=true use it
# max_entries = 1000
# ttl_secs    = 300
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
    write_if_absent(&dir.join("labels.toml"), DEFAULT_LABELS_TOML)?;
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
    write_if_absent(&dir.join("gateway.toml"), DEFAULT_GATEWAY_TOML)?;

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
        // cleanly. On unix, `exec` only returns on error, which we surface as
        // an Err; on non-unix we run the daemon as a child and exit with its
        // status.
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--config-dir").arg(&dir);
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
    // The daemon writes daemon.json only AFTER both listeners bind, so its
    // appearance is our "healthy" signal. Remove any stale copy (a previous
    // crash can leave one behind) so the poll below only ever sees a FRESH
    // one. Safe here: a live daemon would have been detected by the pid check
    // above and we'd have returned early.
    let daemon_json_path = dir.join("daemon.json");
    let _ = std::fs::remove_file(&daemon_json_path);

    let mut child = std::process::Command::new(exe)
        .arg("--config-dir")
        .arg(&dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let pid = child.id();
    // Don't claim success until the daemon is actually up: a port collision
    // (another daemon on the same ports) makes the child exit at bind, and with
    // stdout/stderr sent to /dev/null that death is otherwise silent.
    wait_for_daemon_ready(&mut child, &daemon_json_path, std::time::Duration::from_secs(2))?;
    println!("spendwall-daemon started (pid={pid})");
    Ok(())
}

/// Poll for the daemon's `daemon.json` (written only once both listeners bind)
/// while watching the child for an early exit. Returns `Ok(())` once the file
/// appears, or an error if the child exits first or the deadline passes.
fn wait_for_daemon_ready(
    child: &mut std::process::Child,
    daemon_json_path: &std::path::Path,
    timeout: std::time::Duration,
) -> Result<()> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Err(anyhow::anyhow!(
                "spendwall-daemon exited before it became ready ({status}) — \
                 a port may already be in use (run `spendwall status`); \
                 retry in the foreground with `spendwall start --foreground` to see the error"
            ));
        }
        if daemon_json_path.exists() {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            // Give up waiting but leave the child running — it may yet come up.
            // Surfacing a timeout is better than a false "started".
            return Err(anyhow::anyhow!(
                "spendwall-daemon did not become ready within {timeout:?}; \
                 check `spendwall status` or run `spendwall start --foreground`"
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// What `spendwall stop` decided to do. Split out (like `status_inner`) so
/// tests can pin the dead-PID path without observing signals.
#[derive(Debug, PartialEq, Eq)]
pub enum StopOutcome {
    /// No PID file, or the recorded PID is not alive — nothing signaled.
    NotRunning,
    /// SIGTERM sent to the live recorded PID.
    Signaled(u32),
}

pub fn stop_inner(dir: &str) -> Result<StopOutcome> {
    let dir = expand(dir);
    let pid_path = dir.join("spendwall.pid");
    if !pid_path.exists() {
        return Ok(StopOutcome::NotRunning);
    }
    let pid: u32 = std::fs::read_to_string(&pid_path)?.trim().parse()?;
    // Stale PID content is steady-state now that stop keeps the file (see
    // below) — never signal a dead PID: claiming "sent SIGTERM" would be
    // misleading, and the number could have been recycled by an unrelated
    // process between daemon death and now.
    if !pid_alive(pid) {
        return Ok(StopOutcome::NotRunning);
    }
    #[cfg(unix)]
    // SAFETY: kill(pid, SIGTERM) sends a normal termination signal; no
    // memory or thread invariants are involved.
    unsafe {
        libc::kill(pid as i32, libc::SIGTERM);
    }
    // Deliberately do NOT remove the PID file: the daemon's flock — not the
    // file's existence — is the source of truth, and deleting the path while
    // an old daemon still holds the lock on its inode would let a new daemon
    // lock a fresh inode → two daemons. Dead-PID content is already handled
    // by the pid_alive() checks on every read side.
    Ok(StopOutcome::Signaled(pid))
}

pub fn stop(dir: &str) -> Result<()> {
    match stop_inner(dir)? {
        StopOutcome::NotRunning => println!("no daemon running"),
        StopOutcome::Signaled(pid) => println!("sent SIGTERM to pid={pid}"),
    }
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

    // A TCP probe alone is misleading: with default ports, another daemon (or
    // unrelated service) answering on the panel port would make us report
    // "online" even though OUR daemon is dead. Require a live recorded pid too,
    // so a dead/null pid is never reported as online.
    let port_answering = if let Some(p) = port {
        std::net::TcpStream::connect_timeout(
            &format!("127.0.0.1:{p}").parse().unwrap(),
            std::time::Duration::from_millis(200),
        )
        .is_ok()
    } else {
        false
    };
    let online = port_answering && pid.is_some();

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
    // The daemon binds a RELATIVE `sdk_uds.path` ("spendwall.sock") anchored to
    // the config dir, so resolve it the same way the rest of the CLI does
    // (`sock_path`) — `shellexpand::tilde` alone would leave it relative to the
    // process cwd and falsely report the socket missing.
    let sock_buf = sock_path(&dir_p);
    let sock = sock_buf.display().to_string();
    let sock_path = sock_buf.as_path();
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

        // Functional probe: hit /v1/health over the UDS. The socket file
        // existing tells us nothing about whether the daemon's actors are
        // alive — historically a crashed-but-not-cleaned-up daemon could
        // leave the socket behind. The /v1/health endpoint runs a real
        // policy-engine evaluate and reports back, so this surfaces silent
        // degradation that file-existence checks miss.
        out.push_str("\n## /v1/health\n");
        match probe_health_uds(sock_path) {
            Ok(body) => {
                let v: serde_json::Value = serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
                let engine = v["policy_engine"].as_str().unwrap_or("?");
                let fail_open = v["fail_open_on_policy_unavailable"].as_bool();
                let version = v["daemon_version"].as_str().unwrap_or("?");
                let engine_marker = if engine == "ok" { "ok" } else { "warn" };
                out.push_str(&format!("- policy_engine: {engine} ({engine_marker})\n"));
                out.push_str(&format!("- daemon_version: {version}\n"));
                match fail_open {
                    Some(true) => out.push_str("- fail_open_on_policy_unavailable: true (default)\n"),
                    Some(false) => out.push_str("- fail_open_on_policy_unavailable: false (fail-closed)\n"),
                    None => out.push_str("- fail_open_on_policy_unavailable: ? (field missing)\n"),
                }
            }
            Err(e) => out.push_str(&format!("- probe failed: {e}\n")),
        }
    } else {
        out.push_str(&format!("- `{sock}`: offline (socket missing)\n"));
    }

    Ok(out)
}

/// Probe `/v1/health` over the daemon's UDS and return the response body.
/// Both 200 and 503 carry the health JSON; doctor surfaces it either way.
fn probe_health_uds(sock_path: &std::path::Path) -> anyhow::Result<String> {
    let (_status, body) = uds_request(sock_path, "", "GET", "/v1/health", None)?;
    Ok(body)
}

pub fn doctor(dir: &str, health: bool) -> Result<()> {
    if health {
        return doctor_health(dir);
    }
    let report = doctor_inner(dir)?;
    println!("{report}");
    Ok(())
}

/// Container healthcheck: probe the local panel `/api/health` over loopback
/// (which passes the access guard) and exit non-zero if it is not "ok". Uses a
/// dependency-free std TCP client so it works on a distroless image (no shell).
fn doctor_health(dir: &str) -> Result<()> {
    let dir = expand(dir);
    let port = spendwall_config::Config::load_from_path(&dir.join("config.toml"))
        .map(|c| c.listeners.panel.port)
        .unwrap_or(4747);
    if probe_panel_health(port)? {
        println!("ok");
        Ok(())
    } else {
        anyhow::bail!("panel health check failed on 127.0.0.1:{port}")
    }
}

fn probe_panel_health(port: u16) -> Result<bool> {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")?;
    let mut buf = String::new();
    stream.read_to_string(&mut buf)?;
    Ok(buf.contains("200 OK") && buf.trim_end().ends_with("ok"))
}

/// `spendwall ls --by app|agent --since 1h|1d|7d|30d --limit N`
///
/// Reads the audit DB directly (no daemon RPC). Useful when the daemon is
/// down and you still want to see what was spent. Builds a one-shot tokio
/// runtime per invocation — heavyweight but acceptable for an interactive
/// CLI; keeps `main.rs` sync so other subcommands aren't perturbed.
pub fn ls(dir: &str, by: crate::cli::LsBy, since: crate::cli::LsSince, limit: i64) -> Result<()> {
    let dir = expand(dir);
    let db = dir.join("spendwall.db");
    if !db.exists() {
        anyhow::bail!("audit database not found at {} — start the daemon at least once first", db.display());
    }
    let header = match by {
        crate::cli::LsBy::App => "APP",
        crate::cli::LsBy::Agent => "AGENT",
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let body = rt.block_on(async move {
        let pool = spendwall_audit::open_pool(&db).await?;
        let q = spendwall_audit::AuditQuery::new(pool);
        let since_ts = chrono::Utc::now() - since.duration();
        let rows: Vec<(String, i64)> = match by {
            crate::cli::LsBy::App => q
                .per_app(since_ts, limit, &spendwall_audit::TeamScope::admin())
                .await?
                .into_iter()
                .map(|r| (r.app, r.cost_cents))
                .collect(),
            crate::cli::LsBy::Agent => q
                .per_agent(since_ts, limit, &spendwall_audit::TeamScope::admin())
                .await?
                .into_iter()
                .map(|r| (r.agent_id, r.cost_cents))
                .collect(),
        };
        Ok::<_, anyhow::Error>(rows)
    })?;
    println!("{}", format_two_column_table(header, "COST", &body));
    Ok(())
}

/// Coarse humanized label for a cap period (the four supported windows).
fn period_label(secs: u64) -> String {
    match secs {
        3600 => "1h".into(),
        86400 => "1d".into(),
        604800 => "7d".into(),
        2592000 => "30d".into(),
        n => format!("{n}s"),
    }
}

fn scope_summary(scope: &spendwall_core::ScopePredicate) -> String {
    let mut parts = Vec::new();
    if let Some(p) = &scope.provider {
        parts.push(format!("provider={p}"));
    }
    if let Some(a) = &scope.agent_id {
        parts.push(format!("agent={a}"));
    }
    if let Some(m) = &scope.model_glob {
        parts.push(format!("model={m}"));
    }
    if let Some(app) = &scope.app {
        parts.push(format!("app={app}"));
    }
    for (k, v) in &scope.tags {
        parts.push(format!("{k}={v}"));
    }
    if parts.is_empty() {
        "(all)".into()
    } else {
        parts.join(" ")
    }
}

/// `spendwall caps list|add|rm` — manage caps.toml; the daemon hot-reloads.
pub fn caps(dir: &str, action: CapsAction) -> Result<()> {
    let dir = expand(dir);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("caps.toml");
    match action {
        CapsAction::List => {
            let caps = spendwall_policy::caps_file::CapsFile::load_from_path(&path)
                .map(|f| f.caps)
                .unwrap_or_default();
            if caps.is_empty() {
                println!("no caps configured ({})", path.display());
                return Ok(());
            }
            for c in caps {
                println!(
                    "{:<20} {:>9} / {:<4} {:<16} {}",
                    c.id.as_str(),
                    format_cents(c.limit_cents),
                    period_label(c.period.0.as_secs()),
                    serde_json::to_string(&c.action).unwrap_or_default().trim_matches('"'),
                    scope_summary(&c.scope),
                );
            }
        }
        CapsAction::Add { id, period, limit_cents, action, provider, agent, model, app } => {
            let mut doc = format!(
                "id = \"{id}\"\nperiod = \"{period}\"\nlimit_cents = {limit_cents}\naction = \"{action}\"\n"
            );
            let mut scope = String::new();
            for (k, v) in [("provider", provider), ("agent_id", agent), ("model_glob", model), ("app", app)] {
                if let Some(v) = v {
                    scope.push_str(&format!("{k} = \"{v}\"\n"));
                }
            }
            if !scope.is_empty() {
                doc.push_str("[scope]\n");
                doc.push_str(&scope);
            }
            let cap: spendwall_policy::types::Cap =
                toml::from_str(&doc).map_err(|e| anyhow::anyhow!("invalid cap: {e}"))?;
            spendwall_policy::caps_write::upsert_cap(&path, &cap)?;
            println!("wrote cap '{id}' to {} (daemon hot-reloads on save)", path.display());
        }
        CapsAction::Rm { id } => {
            spendwall_policy::caps_write::remove_cap(&path, &id)?;
            println!("removed cap '{id}'");
        }
    }
    Ok(())
}

/// One-line status for a key relative to `now`: revoked / expired / active.
fn key_status(rec: &spendwall_auth::KeyRecord, now: chrono::DateTime<chrono::Utc>) -> &'static str {
    if rec.revoked_at.is_some() {
        "revoked"
    } else if rec.expires_at.is_some_and(|exp| now >= exp) {
        "expired"
    } else {
        "active"
    }
}

/// Compact `period limit action` summary for a key's optional budget, or `-`.
fn budget_summary(budget: &Option<spendwall_auth::KeyBudget>) -> String {
    match budget {
        Some(b) => format!("{} {} {}", b.period, format_cents(b.limit_cents), b.action),
        None => "-".into(),
    }
}

/// `spendwall key list|add|revoke` — manage `auth.toml`'s `[[key]]` tables; the
/// daemon's `AuthWatcher` hot-reloads on save. Writes the file directly (no
/// daemon connection), mirroring `spendwall caps`.
pub fn key(dir: &str, action: KeyAction) -> Result<()> {
    let dir = expand(dir);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("auth.toml");
    match action {
        KeyAction::List => {
            let store = spendwall_auth::KeyStore::load_from_path(&path).unwrap_or_default();
            let now = chrono::Utc::now();
            // Named keys only — legacy `[bearer]` tokens are anonymous and have
            // no id/scope/budget to show (and we never print secrets).
            let named: Vec<&spendwall_auth::KeyRecord> = store.records().filter(|r| !r.anonymous).collect();
            if named.is_empty() {
                println!("no keys configured ({})", path.display());
                return Ok(());
            }
            for r in named {
                println!(
                    "{:<20} {:<8} {:<24} {}",
                    r.id.as_str(),
                    key_status(r, now),
                    budget_summary(&r.budget),
                    scope_summary(&r.scope),
                );
            }
        }
        KeyAction::Add {
            id,
            scope_provider,
            scope_agent,
            scope_model,
            scope_app,
            budget_period,
            budget_limit_cents,
            budget_action,
            expires,
        } => {
            // Build the optional per-key budget, validating it through the policy
            // engine (same checks the daemon applies when materializing the cap)
            // so a bad budget is rejected here rather than breaking daemon reload.
            let budget = match (budget_period, budget_limit_cents, budget_action) {
                (None, None, None) => None,
                (Some(period), Some(limit_cents), Some(action)) => {
                    spendwall_policy::key_budget_cap(&id, &period, limit_cents, &action)
                        .map_err(|e| anyhow::anyhow!("invalid budget: {e}"))?;
                    Some(spendwall_auth::KeyBudget { period, limit_cents, action })
                }
                _ => anyhow::bail!(
                    "budget requires all of --budget-period, --budget-limit-cents, --budget-action (or none)"
                ),
            };

            let expires_at = match expires {
                Some(s) => Some(
                    chrono::DateTime::parse_from_rfc3339(&s)
                        .map_err(|e| anyhow::anyhow!("invalid --expires (want RFC3339): {e}"))?
                        .with_timezone(&chrono::Utc),
                ),
                None => None,
            };

            let scope = spendwall_core::ScopePredicate {
                provider: scope_provider,
                agent_id: scope_agent,
                model_glob: scope_model,
                app: scope_app,
                ..Default::default()
            };

            let token = spendwall_auth::generate_token();
            let rec = spendwall_auth::KeyRecord {
                id: id.clone(),
                token: token.clone(),
                scope,
                budget,
                created_at: Some(chrono::Utc::now()),
                expires_at,
                revoked_at: None,
                // Tier 2: CLI key-mint does not set a team scope (admin-only
                // attribution by default; assign via the panel/agent_assignments).
                team_id: None,
                anonymous: false,
            };
            spendwall_auth::upsert_key(&path, &rec)?;

            println!("created key '{id}' in {}", path.display());
            println!();
            println!("  token: {token}");
            println!();
            println!("Save this token now — it will NOT be shown again.");
        }
        KeyAction::Revoke { id } => match spendwall_auth::revoke_key(&path, &id, chrono::Utc::now()) {
            Ok(()) => println!("revoked key '{id}'"),
            Err(spendwall_auth::KeyWriteError::NotFound(_)) => {
                anyhow::bail!("no such key: {id}")
            }
            Err(e) => return Err(e.into()),
        },
    }
    Ok(())
}

/// A fixed, deterministic catalog for the demo: (agent, app, source).
const DEMO_ACTORS: &[(&str, &str, spendwall_core::Source)] = &[
    ("research-agent", "claude-code", spendwall_core::Source::Proxy),
    ("support-bot", "cursor", spendwall_core::Source::SdkTs),
    ("data-pipeline", "custom-python", spendwall_core::Source::SdkPython),
];
pub(crate) const DEMO_MODELS: &[(&str, &str)] =
    &[("anthropic", "claude-opus-5-5"), ("openai", "gpt-6.3-astra"), ("anthropic", "claude-sonnet-5-5")];

/// Token counts consistent with the bundled price of `provider/model`: the
/// cost is split roughly half input / half output and each half is converted
/// back to tokens, so `estimate_cents(in, out) == cents` for the demo models.
pub(crate) fn demo_tokens(provider: &str, model: &str, cents: i64) -> (i64, i64) {
    let Some(price) = spendwall_config::schema::PricingTable::default().lookup(provider, model).cloned()
    else {
        return (0, 0);
    };
    let in_cents = cents / 2;
    let out_cents = cents - in_cents;
    let to_tokens = |c: i64, per_1m: i64| if per_1m > 0 { c * 1_000_000 / per_1m } else { 0 };
    (to_tokens(in_cents, price.input_cents_per_1m), to_tokens(out_cents, price.output_cents_per_1m))
}

/// Build one synthetic spend AuditEvent for the demo seed.
fn demo_event(
    ts: chrono::DateTime<chrono::Utc>,
    actor_i: usize,
    model_i: usize,
    cents: i64,
    decision: &str,
    outcome: spendwall_core::Outcome,
) -> Result<spendwall_core::AuditEvent> {
    let (agent, app, source) = DEMO_ACTORS[actor_i % DEMO_ACTORS.len()];
    let (provider, model) = DEMO_MODELS[model_i % DEMO_MODELS.len()];
    let allowed = decision == "allowed";
    let (input_tokens, output_tokens) = demo_tokens(provider, model, cents);
    Ok(spendwall_core::AuditEvent {
        spend: spendwall_core::SpendEvent {
            request_id: spendwall_core::RequestId::new(),
            ts,
            agent_id: spendwall_core::AgentId::parse(agent)?,
            provider: provider.to_string(),
            model: Some(model.to_string()),
            source,
            input_tokens: Some(input_tokens),
            output_tokens: Some(output_tokens),
            estimated_cost_cents: cents,
            actual_cost_cents: if allowed { Some(cents) } else { None },
            // Synthetic TTFT for the demo Latency card: a plausible fraction of
            // total latency on allowed (streamed) events; None otherwise.
            ttft_ms: if allowed { Some(40 + (cents % 120)) } else { None },
            // Demo seed data: no team scope (admin-only / unassigned).
            team_id: None,
            tags: std::collections::HashMap::new(),
        },
        decision_str: decision.to_string(),
        binding_caps: vec![],
        upstream_status: if allowed { Some(200) } else { None },
        duration_ms: Some(120 + (cents % 400)),
        outcome,
        peer: Some(spendwall_core::PeerInfo {
            pid: 1000 + actor_i as i32,
            uid: 501,
            exe_path: None,
            app_label: Some(app.to_string()),
        }),
    })
}

/// Seed the audit DB with a realistic 24h scenario. Pure data writes — no network.
async fn seed_demo_data(pool: &spendwall_audit::AuditPool) -> Result<()> {
    use spendwall_core::Outcome;
    let now = chrono::Utc::now();
    let (writer, h) = spendwall_audit::AuditWriter::spawn(pool.clone(), 256);

    // ~24h of mostly-allowed spend: one-plus events per hour, rotating actor/model.
    let mut n = 0usize;
    for hour in 0..24i64 {
        let ts = now - chrono::Duration::hours(23 - hour);
        let bursts = 1 + (hour % 3); // 1..=3 events that hour
        for b in 0..bursts {
            let cents = 6 + ((hour * 7 + b * 13) % 70); // 6..=75
            h.send(demo_event(ts, n, n + hour as usize, cents, "allowed", Outcome::Success)?);
            n += 1;
        }
    }

    // A few recent gated spends (decision != allowed → gated-activity table).
    h.send(demo_event(now - chrono::Duration::minutes(42), 2, 0, 180, "blocked", Outcome::CapBlocked)?);
    h.send(demo_event(now - chrono::Duration::minutes(28), 0, 1, 95, "blocked", Outcome::CapBlocked)?);
    h.send(demo_event(
        now - chrono::Duration::minutes(11),
        2,
        0,
        2500,
        "require_approval",
        Outcome::ApprovalTimeout,
    )?);
    drop(h);
    writer.await?;

    // One pending approval (expires in the future so expire_stale keeps it).
    let approval = spendwall_audit::approvals::ApprovalRow {
        id: spendwall_core::RequestId::new().as_str().to_string(),
        created_at: now - chrono::Duration::minutes(11),
        agent_id: "data-pipeline".to_string(),
        requested_action: "spend up to $25.00 on anthropic/claude-opus-5-5".to_string(),
        estimated_cost_cents: 2500,
        justification: Some("Batch summarization job exceeds the $20/hour cap".to_string()),
        scope_predicate_json: r#"{"agent_id":"data-pipeline","provider":"anthropic"}"#.to_string(),
        ttl_seconds: 3600,
        valid_for_seconds: 3600,
        expires_at: now + chrono::Duration::hours(1),
    };
    spendwall_audit::approvals::insert_pending(pool, &approval).await?;

    // Two anomaly detections (critical spike + warning daily-spend).
    for (kind, sev, observed, base, z, msg, mins) in [
        ("event_cost", "critical", 4200i64, 300i64, 6.1f64, "single call $42.00 — 6.1σ above baseline", 9i64),
        ("daily_spend", "warning", 18_900, 11_000, 3.4, "today's spend $189.00 — 3.4σ above 30-day mean", 90),
    ] {
        sqlx::query(
            "INSERT INTO anomaly_detections
                (id, ts, agent_id, kind, severity, observed_cents, baseline_mean_cents, z_score, message)
             VALUES (?, ?, 'data-pipeline', ?, ?, ?, ?, ?, ?)",
        )
        .bind(spendwall_core::RequestId::new().as_str())
        .bind((now - chrono::Duration::minutes(mins)).to_rfc3339())
        .bind(kind)
        .bind(sev)
        .bind(observed)
        .bind(base)
        .bind(z)
        .bind(msg)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// `spendwall demo` — reset an isolated dir, seed a realistic scenario, launch.
pub fn demo(dir: &str, no_open: bool, no_panel: bool) -> Result<()> {
    let path = expand(dir);

    // Reset: stop any daemon bound to this dir, then drop the DB files so the
    // scenario is reproducible. Best-effort — a fresh dir has nothing to stop.
    let _ = stop_inner(dir);
    std::thread::sleep(std::time::Duration::from_millis(300));
    for suffix in ["spendwall.db", "spendwall.db-wal", "spendwall.db-shm"] {
        let _ = std::fs::remove_file(path.join(suffix));
    }

    // Idempotent config/caps/pricing/auth, then seed the ledger.
    init(dir)?;
    let db = path.join("spendwall.db");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(async {
        let pool = spendwall_audit::open_pool(&db).await?;
        spendwall_audit::migrations::run_migrations(&pool).await?;
        seed_demo_data(&pool).await
    })?;

    println!("Seeded demo scenario into {}", path.display());
    println!("  • 24h of spend across 3 agents / 3 apps");
    println!("  • 3 gated spends (2 blocked, 1 approval-required)");
    println!("  • 1 pending approval, 2 anomaly detections");

    if no_panel {
        println!("\nLaunch it:\n  spendwall start --dir {d}\n  spendwall panel --dir {d}", d = dir);
        return Ok(());
    }

    // Reuse start + panel; if the daemon binary isn't built yet, fall back to
    // printing the commands rather than failing (the data is already on disk).
    match start(dir, false) {
        Ok(()) => {
            std::thread::sleep(std::time::Duration::from_millis(500));
            panel(dir, no_open)?;
        }
        Err(e) => {
            println!("\nCould not start the daemon automatically ({e}).");
            println!(
                "Build the binaries, then:\n  spendwall start --dir {d}\n  spendwall panel --dir {d}",
                d = dir
            );
        }
    }
    Ok(())
}

/// Render `(label, cents)` rows as a left-aligned label column + a
/// right-aligned dollar column. Empty input prints just the header so
/// callers don't have to special-case `--by app` in a fresh DB.
fn format_two_column_table(left: &str, right: &str, rows: &[(String, i64)]) -> String {
    let label_width = rows.iter().map(|(l, _)| l.chars().count()).max().unwrap_or(0).max(left.len());
    let cost_strs: Vec<String> = rows.iter().map(|(_, c)| format_cents(*c)).collect();
    let cost_width = cost_strs.iter().map(|s| s.chars().count()).max().unwrap_or(0).max(right.len());

    let mut out = format!("{:<lw$}  {:>cw$}\n", left, right, lw = label_width, cw = cost_width);
    for (i, (label, _)) in rows.iter().enumerate() {
        out.push_str(&format!("{:<lw$}  {:>cw$}\n", label, cost_strs[i], lw = label_width, cw = cost_width));
    }
    out
}

fn format_cents(cents: i64) -> String {
    let neg = cents < 0;
    let abs = cents.unsigned_abs();
    let dollars = abs / 100;
    let rem = abs % 100;
    if neg {
        format!("-${dollars}.{rem:02}")
    } else {
        format!("${dollars}.{rem:02}")
    }
}

/// Send a single HTTP/1.1 request over the daemon's UDS and return
/// `(status_code, response_body)`. Mirrors `probe_health_uds` but is
/// generalised to arbitrary method/path/body/bearer combinations.
fn uds_request(
    sock_path: &std::path::Path,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> anyhow::Result<(u16, String)> {
    use std::io::{Read, Write};
    let mut stream = connect_local(sock_path)?;
    let body = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes())?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw)?;
    let status = raw.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let body_start = raw.find("\r\n\r\n").map(|i| i + 4).unwrap_or(raw.len());
    Ok((status, raw[body_start..].to_string()))
}

/// Connect to the daemon's local IPC endpoint. On Unix this is the Unix-domain
/// socket at `sock_path` (with 5s read/write timeouts). On Windows `sock_path`
/// is the named pipe (e.g. `\\.\pipe\spendwall`), opened as a bidirectional
/// file handle — a byte-mode named pipe behaves like a regular file for I/O.
/// Both return a blocking `Read + Write` stream, so the request/response code
/// in `uds_request` is platform-neutral.
#[cfg(unix)]
fn connect_local(sock_path: &std::path::Path) -> std::io::Result<std::os::unix::net::UnixStream> {
    use std::os::unix::net::UnixStream;
    let stream = UnixStream::connect(sock_path)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(std::time::Duration::from_secs(5)))?;
    Ok(stream)
}

#[cfg(windows)]
fn connect_local(sock_path: &std::path::Path) -> std::io::Result<std::fs::File> {
    // The daemon always keeps a server instance waiting, so a direct open
    // succeeds. The server half-closes after the response (`Connection: close`),
    // so the subsequent `read_to_string` terminates without an explicit timeout.
    std::fs::OpenOptions::new().read(true).write(true).open(sock_path)
}

/// Read the first bearer token from `<dir>/auth.toml`.
fn load_token(dir: &std::path::Path) -> anyhow::Result<String> {
    let auth_path = dir.join("auth.toml");
    let s = std::fs::read_to_string(&auth_path)?;
    let parsed: toml::Value = toml::from_str(&s)?;
    parsed
        .get("bearer")
        .and_then(|b| b.get("tokens"))
        .and_then(|t| t.as_array())
        .and_then(|a| a.first())
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| anyhow::anyhow!("no bearer token in {}", auth_path.display()))
}

/// Return the UDS socket path for `dir`. The daemon binds a relative
/// `sdk_uds.path` (`"spendwall.sock"`) anchored to the config dir, so
/// `<dir>/spendwall.sock` is always the canonical path.
fn sock_path(dir: &std::path::Path) -> std::path::PathBuf {
    // Read the actual path from config if it exists, fall back to the
    // default `spendwall.sock` in `dir`.
    let cfg_path = dir.join("config.toml");
    let configured = if cfg_path.exists() {
        match spendwall_config::Config::load_from_path(&cfg_path) {
            Ok(c) => Some(c.listeners.sdk_uds.path),
            Err(_) => {
                eprintln!(
                    "warning: could not read config at {}, using default socket name",
                    cfg_path.display()
                );
                None
            }
        }
    } else {
        None
    };
    let raw = configured.unwrap_or_else(|| "spendwall.sock".into());
    #[cfg(windows)]
    {
        // Windows: the daemon binds a named pipe, not a filesystem socket.
        // Resolve the same pipe name it uses (verbatim for a `\\.\pipe\…` name,
        // else a per-dir synthetic pipe) so the CLI dials the right endpoint.
        std::path::PathBuf::from(spendwall_core::winsec::pipe_name_for(&raw, dir))
    }
    #[cfg(unix)]
    {
        let expanded = shellexpand::tilde(&raw).into_owned();
        let candidate = std::path::Path::new(&expanded);
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            dir.join(candidate)
        }
    }
}

pub fn user(dir: &str, action: UserAction) -> anyhow::Result<()> {
    let dir = expand(dir);
    let token = load_token(&dir)?;
    let sock = sock_path(&dir);
    match action {
        UserAction::Add { username } => {
            let pw = rpassword::prompt_password(format!("Password for {username}: "))?;
            let body = serde_json::json!({"username": username, "password": pw}).to_string();
            let (st, b) = uds_request(&sock, &token, "POST", "/v1/users", Some(&body))?;
            if st == 201 {
                println!("created user {username}");
            } else {
                anyhow::bail!("server: {st} {b}");
            }
        }
        UserAction::List => {
            let (st, b) = uds_request(&sock, &token, "GET", "/v1/users", None)?;
            if st != 200 {
                anyhow::bail!("server: {st} {b}");
            }
            let rows: Vec<serde_json::Value> = serde_json::from_str(&b)?;
            for r in rows {
                println!(
                    "{}\t{}",
                    r["username"].as_str().unwrap_or("?"),
                    r["created_at"].as_str().unwrap_or("")
                );
            }
        }
        UserAction::Passwd { username } => {
            let pw = rpassword::prompt_password(format!("New password for {username}: "))?;
            let body = serde_json::json!({"password": pw}).to_string();
            let path = format!("/v1/users/{username}/password");
            let (st, b) = uds_request(&sock, &token, "POST", &path, Some(&body))?;
            if st == 204 {
                println!("password updated for {username}");
            } else {
                anyhow::bail!("server: {st} {b}");
            }
        }
        UserAction::Rm { username } => {
            let path = format!("/v1/users/{username}");
            let (st, b) = uds_request(&sock, &token, "DELETE", &path, None)?;
            if st == 204 {
                println!("removed user {username}");
            } else {
                anyhow::bail!("server: {st} {b}");
            }
        }
    }
    Ok(())
}

pub fn session(dir: &str, action: SessionAction) -> anyhow::Result<()> {
    let dir = expand(dir);
    let token = load_token(&dir)?;
    let sock = sock_path(&dir);
    match action {
        SessionAction::List => {
            let (st, b) = uds_request(&sock, &token, "GET", "/v1/sessions", None)?;
            if st != 200 {
                anyhow::bail!("server: {st} {b}");
            }
            let rows: Vec<serde_json::Value> = serde_json::from_str(&b)?;
            for r in rows {
                let id = r["id"].as_str().unwrap_or("");
                let short = &id[..id.len().min(12)];
                println!(
                    "{}\t{}\t{}",
                    short,
                    r["username"].as_str().unwrap_or("?"),
                    r["expires_at"].as_str().unwrap_or("")
                );
            }
        }
        SessionAction::Revoke { id } => {
            let path = format!("/v1/sessions/{id}");
            let (st, b) = uds_request(&sock, &token, "DELETE", &path, None)?;
            if st == 204 {
                println!("revoked session {id}");
            } else {
                anyhow::bail!("server: {st} {b}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod ls_format_tests {
    use super::*;

    #[test]
    fn cents_under_a_dollar() {
        assert_eq!(format_cents(7), "$0.07");
        assert_eq!(format_cents(99), "$0.99");
    }

    #[test]
    fn cents_dollars_and_change() {
        assert_eq!(format_cents(123), "$1.23");
        assert_eq!(format_cents(12345), "$123.45");
    }

    #[test]
    fn cents_negative() {
        assert_eq!(format_cents(-50), "-$0.50");
    }

    #[test]
    fn empty_table_prints_header_only() {
        let out = format_two_column_table("APP", "COST", &[]);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("APP"));
    }

    #[test]
    fn table_aligns_columns() {
        let rows = vec![("Cursor".into(), 12345), ("VS Code".into(), 4200)];
        let out = format_two_column_table("APP", "COST", &rows);
        // Sanity: each row line has the same width.
        let widths: Vec<usize> = out.lines().map(|l| l.chars().count()).collect();
        assert!(widths.windows(2).all(|w| w[0] == w[1]), "uneven row widths: {widths:?}");
    }
}

#[cfg(test)]
mod caps_tests {
    use super::*;

    #[test]
    fn add_list_rm_roundtrips_and_rejects_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_str().unwrap();
        let path = dir.path().join("caps.toml");

        caps(
            d,
            CapsAction::Add {
                id: "t".into(),
                period: "1d".into(),
                limit_cents: 5000,
                action: "block".into(),
                provider: Some("anthropic".into()),
                agent: None,
                model: None,
                app: None,
            },
        )
        .unwrap();
        let f = spendwall_policy::caps_file::CapsFile::load_from_path(&path).unwrap();
        assert_eq!(f.caps.len(), 1);
        assert_eq!(f.caps[0].scope.provider.as_deref(), Some("anthropic"));

        // Invalid action is rejected without corrupting the file.
        let bad = caps(
            d,
            CapsAction::Add {
                id: "x".into(),
                period: "1d".into(),
                limit_cents: 1,
                action: "nope".into(),
                provider: None,
                agent: None,
                model: None,
                app: None,
            },
        );
        assert!(bad.is_err());
        assert_eq!(spendwall_policy::caps_file::CapsFile::load_from_path(&path).unwrap().caps.len(), 1);

        caps(d, CapsAction::Rm { id: "t".into() }).unwrap();
        assert_eq!(spendwall_policy::caps_file::CapsFile::load_from_path(&path).unwrap().caps.len(), 0);
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;

    fn add(id: &str, budget: Option<(&str, i64, &str)>) -> KeyAction {
        let (budget_period, budget_limit_cents, budget_action) = match budget {
            Some((p, l, a)) => (Some(p.into()), Some(l), Some(a.into())),
            None => (None, None, None),
        };
        KeyAction::Add {
            id: id.into(),
            scope_provider: None,
            scope_agent: None,
            scope_model: None,
            scope_app: None,
            budget_period,
            budget_limit_cents,
            budget_action,
            expires: None,
        }
    }

    #[test]
    fn add_list_revoke_roundtrips_and_rejects_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_str().unwrap();
        let path = dir.path().join("auth.toml");

        // Add a scoped key with a valid budget.
        key(
            d,
            KeyAction::Add {
                id: "ci".into(),
                scope_provider: Some("anthropic".into()),
                scope_agent: None,
                scope_model: None,
                scope_app: None,
                budget_period: Some("30d".into()),
                budget_limit_cents: Some(10_000),
                budget_action: Some("block".into()),
                expires: None,
            },
        )
        .unwrap();

        let store = spendwall_auth::KeyStore::load_from_path(&path).unwrap();
        let rec = store.records().find(|r| r.id == "ci").expect("key persisted");
        assert!(!rec.anonymous);
        assert!(rec.token.starts_with("swk_"));
        assert_eq!(rec.scope.provider.as_deref(), Some("anthropic"));
        let b = rec.budget.as_ref().expect("budget persisted");
        assert_eq!((b.period.as_str(), b.limit_cents, b.action.as_str()), ("30d", 10_000, "block"));
        assert!(rec.is_valid(chrono::Utc::now()));

        // Invalid budget action is rejected without corrupting the file.
        let bad = key(d, add("bad", Some(("30d", 10_000, "nuke"))));
        assert!(bad.is_err());
        let store = spendwall_auth::KeyStore::load_from_path(&path).unwrap();
        assert!(store.records().all(|r| r.id != "bad"));

        // A partial budget (missing fields) is also rejected.
        let partial = key(
            d,
            KeyAction::Add {
                id: "partial".into(),
                scope_provider: None,
                scope_agent: None,
                scope_model: None,
                scope_app: None,
                budget_period: Some("30d".into()),
                budget_limit_cents: None,
                budget_action: Some("block".into()),
                expires: None,
            },
        );
        assert!(partial.is_err());

        // Revoke stamps revoked_at so the key no longer resolves as valid.
        key(d, KeyAction::Revoke { id: "ci".into() }).unwrap();
        let store = spendwall_auth::KeyStore::load_from_path(&path).unwrap();
        let rec = store.records().find(|r| r.id == "ci").expect("record kept after revoke");
        assert!(rec.revoked_at.is_some());
        assert!(!rec.is_valid(chrono::Utc::now()));

        // Revoking an unknown key is a friendly error, not a panic.
        let missing = key(d, KeyAction::Revoke { id: "ghost".into() });
        assert!(missing.is_err());
    }

    #[test]
    fn add_without_budget_persists_bare_key() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_str().unwrap();
        let path = dir.path().join("auth.toml");

        key(d, add("plain", None)).unwrap();
        let store = spendwall_auth::KeyStore::load_from_path(&path).unwrap();
        let rec = store.records().find(|r| r.id == "plain").expect("key persisted");
        assert!(rec.budget.is_none());
        assert!(rec.expires_at.is_none());
    }
}

#[cfg(test)]
mod demo_tests {
    use super::*;

    #[tokio::test]
    async fn seed_populates_every_dashboard_surface() {
        let dir = tempfile::tempdir().unwrap();
        let pool = spendwall_audit::open_pool(&dir.path().join("spendwall.db")).await.unwrap();
        spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
        seed_demo_data(&pool).await.unwrap();

        let q = spendwall_audit::AuditQuery::new(pool.clone());
        let since = chrono::Utc::now() - chrono::Duration::days(2);
        assert!(
            !q.per_agent(since, 50, &spendwall_audit::TeamScope::admin()).await.unwrap().is_empty(),
            "per-agent breakdown"
        );
        assert!(
            !q.per_app(since, 50, &spendwall_audit::TeamScope::admin()).await.unwrap().is_empty(),
            "per-app breakdown"
        );
        assert!(
            !q.period_series(since, &spendwall_audit::TeamScope::admin()).await.unwrap().is_empty(),
            "spend chart"
        );
        assert_eq!(
            q.recent_non_allowed(since, 50, &spendwall_audit::TeamScope::admin()).await.unwrap().len(),
            3,
            "gated activity"
        );
        assert_eq!(q.list_recent_detections(10).await.unwrap().len(), 2, "anomalies");
        assert_eq!(
            spendwall_audit::approvals::list_pending(&pool).await.unwrap().len(),
            1,
            "pending approval"
        );
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;

    // `start` must NOT claim success when the daemon dies at bind (e.g. a port
    // is already in use). We model that here without spawning the real daemon
    // (which would register FSEvents watchers and make the test timing-flaky):
    // occupy a port, then point `wait_for_daemon_ready` at a child that exits
    // immediately — exactly how the daemon behaves when its `TcpListener::bind`
    // fails. The poll must surface an error, never a false "ready".
    #[test]
    #[cfg(unix)]
    fn wait_for_daemon_ready_errors_when_child_exits_before_ready() {
        let dir = tempfile::tempdir().unwrap();
        // Occupy a port to mirror the real collision scenario.
        let _occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();

        let daemon_json = dir.path().join("daemon.json");
        // `true` exits 0 immediately and never writes daemon.json — stand-in for
        // a daemon that bails at bind. (The exit code is irrelevant; what matters
        // is that the child is gone before the readiness file appears.)
        let mut child = std::process::Command::new("true")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();

        let res = wait_for_daemon_ready(&mut child, &daemon_json, std::time::Duration::from_secs(2));
        assert!(res.is_err(), "expected start to report failure when the daemon exits before ready");
        assert!(!daemon_json.exists(), "no daemon.json should have been written");
    }

    // The happy path: once daemon.json appears (what the real daemon writes only
    // after both listeners bind), readiness is reported promptly.
    #[test]
    #[cfg(unix)]
    fn wait_for_daemon_ready_succeeds_once_status_file_appears() {
        let dir = tempfile::tempdir().unwrap();
        let daemon_json = dir.path().join("daemon.json");
        std::fs::write(&daemon_json, "{}").unwrap();

        // A long-lived child that we control; readiness must come from the file,
        // not the child exiting. Killed at the end so nothing leaks.
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let res = wait_for_daemon_ready(&mut child, &daemon_json, std::time::Duration::from_secs(2));
        let _ = child.kill();
        let _ = child.wait();
        assert!(res.is_ok(), "ready file present should report success: {res:?}");
    }
}
