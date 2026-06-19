use anyhow::Result;
use clap::Parser;
use spendwall_cli::cli::{Cli, Command};
use spendwall_cli::commands;

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Command::Init { dir } => commands::init(&dir),
        Command::Start { dir, foreground } => commands::start(&dir, foreground),
        Command::Stop { dir } => commands::stop(&dir),
        Command::Status { dir } => commands::status(&dir),
        Command::Panel { dir, no_open } => commands::panel(&dir, no_open),
        Command::Doctor { dir, health } => commands::doctor(&dir, health),
        Command::Ls { dir, by, since, limit } => commands::ls(&dir, by, since, limit),
        Command::User { dir, action } => commands::user(&dir, action),
        Command::Session { dir, action } => commands::session(&dir, action),
        Command::Caps { dir, action } => commands::caps(&dir, action),
        Command::Key { dir, action } => commands::key(&dir, action),
        Command::Demo { dir, no_open, no_panel } => commands::demo(&dir, no_open, no_panel),
        Command::Version => commands::version(),
    }
}
