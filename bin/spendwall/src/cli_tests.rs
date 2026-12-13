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

// Asserts Unix 0600 mode bits on auth.toml — Windows hardens via ACLs instead.
#[cfg(unix)]
#[test]
fn init_writes_auth_toml_with_one_bearer_token_at_0600() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    crate::commands::init(&dir.path().to_string_lossy()).unwrap();
    let path = dir.path().join("auth.toml");
    assert!(path.exists(), "auth.toml not written");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "auth.toml must be 0600 (got {:o})", mode);
    let content = std::fs::read_to_string(&path).unwrap();
    assert!(content.contains("[bearer]"), "missing [bearer] table:\n{content}");
    assert!(content.contains("swk_"), "missing swk_ token prefix:\n{content}");

    #[derive(serde::Deserialize)]
    struct AuthFile {
        bearer: BearerSection,
    }
    #[derive(serde::Deserialize)]
    struct BearerSection {
        tokens: Vec<String>,
    }
    let parsed: AuthFile = toml::from_str(&content).expect("auth.toml must parse");
    assert_eq!(parsed.bearer.tokens.len(), 1);
    assert!(parsed.bearer.tokens[0].starts_with("swk_"));
}

#[test]
fn init_writes_pricing_toml_with_known_models() {
    use spendwall_config::schema::PricingTable;
    let dir = tempfile::tempdir().unwrap();
    crate::commands::init(&dir.path().to_string_lossy()).unwrap();
    let pricing = PricingTable::load_from_path(&dir.path().join("pricing.toml")).unwrap();
    let openai_4o = pricing.lookup("openai", "gpt-4o").expect("must include gpt-4o");
    assert!(openai_4o.input_cents_per_1m > 0);
    let claude = pricing
        .lookup("anthropic", "claude-3-5-sonnet-20241022")
        .or_else(|| pricing.lookup("anthropic", "claude-3-5-sonnet-latest"))
        .expect("must include a claude-3-5-sonnet entry");
    assert!(claude.output_cents_per_1m > claude.input_cents_per_1m);
}

#[test]
fn demo_seed_tokens_reprice_to_seeded_cents() {
    // The demo seeds hard-coded cents; its token counts must reprice to exactly
    // those cents under the bundled table, for every demo model.
    use spendwall_config::schema::PricingTable;
    let table = PricingTable::default();
    for &(provider, model) in crate::commands::DEMO_MODELS {
        let price = table.lookup(provider, model).unwrap_or_else(|| panic!("{model} priced"));
        for cents in [6i64, 41, 75, 95, 180, 2500] {
            let (i, o) = crate::commands::demo_tokens(provider, model, cents);
            assert_eq!(price.estimate_cents(i, o), cents, "{model} @ {cents}c");
        }
    }
}
