// `auth_init` lives in the daemon library (`spendwall_daemon::auth_init`) so
// `spendwall init` (CLI) can call into it; this binary doesn't use it
// directly today, hence no `use` here.
use anyhow::{Context, Result};
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "spendwall-daemon", version)]
struct Cli {
    #[arg(long, env = "SPENDWALL_DIR", default_value = "~/.spendwall")]
    config_dir: String,
    #[arg(long, default_value = "info")]
    log_level: String,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    // Ignore the result: a re-installation in the same process (test re-runs,
    // future restart-without-fork paths) returns Err but doesn't break the
    // first install we care about. Using `let _ =` rather than `?` so a
    // SetGlobalDefaultError doesn't bubble up and abort startup.
    let _ = spendwall_daemon::runtime::build_subscriber(&cli.log_level);

    // On Windows, if the SCM launched us this blocks for the service lifetime
    // and returns Ok(true) once the service stops. If we were NOT launched by
    // the SCM (a normal console run), it returns Ok(false) and we fall through
    // to the console path below (Ctrl-C shutdown). No-op on Unix.
    #[cfg(windows)]
    {
        if spendwall_daemon::service::try_run_as_service(&cli.config_dir)? {
            return Ok(());
        }
    }

    let dir = PathBuf::from(shellexpand::tilde(&cli.config_dir).into_owned());
    std::fs::create_dir_all(&dir).with_context(|| format!("create config dir {}", dir.display()))?;

    // Self-singleton: hold an exclusive flock on spendwall.pid for the whole
    // daemon lifetime. A second start — CLI, SDK auto-spawn, supervisor retry,
    // anything — attaches: it reports the live daemon and exits 0.
    let _guard = match spendwall_daemon::pid::acquire(&dir)
        .with_context(|| format!("lock {}/spendwall.pid", dir.display()))?
    {
        spendwall_daemon::pid::Acquire::Acquired(g) => g,
        spendwall_daemon::pid::Acquire::AlreadyRunning(pid) => {
            match pid {
                Some(p) => eprintln!("spendwall-daemon already running (pid {p})"),
                None => eprintln!("spendwall-daemon already running"),
            }
            return Ok(());
        }
    };

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(spendwall_daemon::wire::run(dir))
}
