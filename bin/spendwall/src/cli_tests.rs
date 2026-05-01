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

#[test]
fn init_writes_pricing_toml_with_known_models() {
    use spendwall_config::schema::PricingTable;
    let dir = tempfile::tempdir().unwrap();
    crate::commands::init(&dir.path().to_string_lossy()).unwrap();
    let pricing = PricingTable::load_from_path(&dir.path().join("pricing.toml")).unwrap();
    let openai_4o = pricing.lookup("openai", "gpt-4o").expect("must include gpt-4o");
    assert!(openai_4o.input_cents_per_1k > 0);
    let claude = pricing
        .lookup("anthropic", "claude-3-5-sonnet-20241022")
        .or_else(|| pricing.lookup("anthropic", "claude-3-5-sonnet-latest"))
        .expect("must include a claude-3-5-sonnet entry");
    assert!(claude.output_cents_per_1k > claude.input_cents_per_1k);
}
