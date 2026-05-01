use crate::schema::{ModelPrice, PricingTable};

#[test]
fn pricing_lookup_exact_match() {
    let table = PricingTable {
        models: vec![
            ModelPrice {
                provider: "openai".into(),
                name: "gpt-4o".into(),
                input_cents_per_1k: 250,
                output_cents_per_1k: 1000,
            },
            ModelPrice {
                provider: "anthropic".into(),
                name: "claude-3-5-sonnet-20241022".into(),
                input_cents_per_1k: 300,
                output_cents_per_1k: 1500,
            },
        ],
    };
    let p = table.lookup("openai", "gpt-4o").unwrap();
    assert_eq!(p.input_cents_per_1k, 250);
    assert_eq!(p.output_cents_per_1k, 1000);
}

#[test]
fn pricing_lookup_glob_prefix_fallback() {
    let table = PricingTable {
        models: vec![ModelPrice {
            provider: "anthropic".into(),
            name: "claude-3-5-sonnet-*".into(),
            input_cents_per_1k: 300,
            output_cents_per_1k: 1500,
        }],
    };
    let p = table.lookup("anthropic", "claude-3-5-sonnet-20241022").unwrap();
    assert_eq!(p.input_cents_per_1k, 300);
}

#[test]
fn pricing_lookup_unknown_returns_none() {
    let table = PricingTable { models: vec![] };
    assert!(table.lookup("openai", "gpt-4o").is_none());
}

#[test]
fn pricing_estimate_multiplies_per_1k() {
    let p = ModelPrice {
        provider: "openai".into(),
        name: "gpt-4o".into(),
        input_cents_per_1k: 250,
        output_cents_per_1k: 1000,
    };
    // 1000 input + 500 output → 250 + 500 = 750 cents.
    assert_eq!(p.estimate_cents(1000, 500), 750);
    // Rounds up so we never under-estimate (floor-division is silently lossy).
    assert_eq!(p.estimate_cents(1, 0), 1);
    assert_eq!(p.estimate_cents(0, 1), 1);
}
