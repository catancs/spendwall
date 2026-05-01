use super::cli::*;
use clap::Parser;

#[test]
fn version_command_parses() {
    let cli = Cli::try_parse_from(["spendwall", "version"]).unwrap();
    assert!(matches!(cli.cmd, Command::Version));
}

#[test]
fn init_uses_default_dir() {
    let cli = Cli::try_parse_from(["spendwall", "init"]).unwrap();
    if let Command::Init { dir } = cli.cmd {
        assert_eq!(dir, "~/.spendwall");
    } else {
        panic!("expected Init");
    }
}
