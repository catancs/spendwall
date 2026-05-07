// `auth_init` lives in the daemon library (`spendwall_daemon::auth_init`) so
// `spendwall init` (CLI) can call into it; this binary doesn't use it
// directly today, hence no `use` here.
use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "spendwall-daemon", version)]
struct Cli {
    #[arg(long, default_value = "~/.spendwall")]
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

    let dir = PathBuf::from(shellexpand::tilde(&cli.config_dir).into_owned());
    std::fs::create_dir_all(&dir)?;

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(spendwall_daemon::wire::run(dir))
}
