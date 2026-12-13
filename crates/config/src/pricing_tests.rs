use crate::schema::{ModelPrice, PricingTable};

#[test]
fn pricing_lookup_exact_match() {
    let table = PricingTable {
        models: vec![
            ModelPrice {
                provider: "openai".into(),
                name: "gpt-4o".into(),
                input_cents_per_1m: 250,
                output_cents_per_1m: 1000,
            },
            ModelPrice {
                provider: "anthropic".into(),
                name: "claude-3-5-sonnet-20241022".into(),
                input_cents_per_1m: 300,
                output_cents_per_1m: 1500,
            },
        ],
    };
    let p = table.lookup("openai", "gpt-4o").unwrap();
    assert_eq!(p.input_cents_per_1m, 250);
    assert_eq!(p.output_cents_per_1m, 1000);
}

#[test]
fn pricing_lookup_glob_prefix_fallback() {
    let table = PricingTable {
        models: vec![ModelPrice {
            provider: "anthropic".into(),
            name: "claude-3-5-sonnet-*".into(),
            input_cents_per_1m: 300,
            output_cents_per_1m: 1500,
        }],
    };
    let p = table.lookup("anthropic", "claude-3-5-sonnet-20241022").unwrap();
    assert_eq!(p.input_cents_per_1m, 300);
}

#[test]
fn pricing_lookup_unknown_returns_none() {
    // A model in NEITHER the operator table nor the bundled defaults still
    // resolves to None → 0 cents. `gpt-4o` would now hit the bundled default
    // fallback, so we use a provider/model pair that no table lists.
    let table = PricingTable { models: vec![] };
    assert!(table.lookup("nonesuch-provider", "totally-made-up-model").is_none());
}

#[test]
fn pricing_handle_swap_replaces_table() {
    use crate::pricing_handle::PricingHandle;
    let initial = PricingTable { models: vec![] };
    let handle = PricingHandle::new(initial);
    let v1 = handle.snapshot();
    assert!(v1.models.is_empty());
    let next = PricingTable {
        models: vec![ModelPrice {
            provider: "openai".into(),
            name: "gpt-4o".into(),
            input_cents_per_1m: 250,
            output_cents_per_1m: 1000,
        }],
    };
    handle.swap(next);
    let v2 = handle.snapshot();
    assert_eq!(v2.models.len(), 1);
    // v1 (the prior Arc) is unaffected by the swap.
    assert!(v1.models.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn pricing_handle_two_readers_observe_swap() {
    use crate::pricing_handle::PricingHandle;
    use std::sync::Arc;
    use tokio::sync::Barrier;

    let handle = PricingHandle::new(PricingTable { models: vec![] });

    // Two-stage barrier: readers take pre-swap snapshot, hit barrier so the
    // main task can swap, then take post-swap snapshot. Each reader must see
    // the new entry on its post-swap load.
    let pre_barrier = Arc::new(Barrier::new(3));
    let post_barrier = Arc::new(Barrier::new(3));

    let h1 = handle.clone();
    let pre1 = pre_barrier.clone();
    let post1 = post_barrier.clone();
    let t1 = tokio::spawn(async move {
        let pre = h1.snapshot();
        assert!(pre.models.is_empty());
        pre1.wait().await;
        post1.wait().await;
        let post = h1.snapshot();
        assert_eq!(post.models.len(), 1);
        assert_eq!(post.models[0].name, "gpt-4o");
    });

    let h2 = handle.clone();
    let pre2 = pre_barrier.clone();
    let post2 = post_barrier.clone();
    let t2 = tokio::spawn(async move {
        let pre = h2.snapshot();
        assert!(pre.models.is_empty());
        pre2.wait().await;
        post2.wait().await;
        let post = h2.snapshot();
        assert_eq!(post.models.len(), 1);
        assert_eq!(post.models[0].name, "gpt-4o");
    });

    // Wait for both readers to confirm pre-swap state, then swap.
    pre_barrier.wait().await;
    handle.swap(PricingTable {
        models: vec![ModelPrice {
            provider: "openai".into(),
            name: "gpt-4o".into(),
            input_cents_per_1m: 250,
            output_cents_per_1m: 1000,
        }],
    });
    post_barrier.wait().await;
    t1.await.unwrap();
    t2.await.unwrap();
}

#[test]
fn pricing_estimate_multiplies_per_1m() {
    let p = ModelPrice {
        provider: "openai".into(),
        name: "gpt-4o".into(),
        input_cents_per_1m: 250,
        output_cents_per_1m: 1000,
    };
    // Prices are cents per 1,000,000 tokens now.
    // 1000 input → ceil(1000*250/1e6) = ceil(0.25) = 1 cent.
    // 500 output → ceil(500*1000/1e6) = ceil(0.5)  = 1 cent.
    // Total = 2 cents.
    assert_eq!(p.estimate_cents(1000, 500), 2);
    // Rounds up so we never under-estimate (floor-division is silently lossy):
    // even a single token at a non-zero per-1M price costs at least 1 cent.
    assert_eq!(p.estimate_cents(1, 0), 1);
    assert_eq!(p.estimate_cents(0, 1), 1);
}

#[test]
fn pricing_default_table_covers_known_models() {
    // `PricingTable::default()` returns the bundled snapshot, so well-known
    // models resolve to their per-1M price even with no operator pricing.toml.
    let table = PricingTable::default();
    let gpt4o = table.lookup("openai", "gpt-4o").expect("gpt-4o in defaults");
    assert_eq!(gpt4o.input_cents_per_1m, 250);
    assert_eq!(gpt4o.output_cents_per_1m, 1000);

    // Glob family coverage for Anthropic.
    let opus = table.lookup("anthropic", "claude-opus-4-1-20250101").expect("opus glob in defaults");
    assert_eq!(opus.input_cents_per_1m, 500);
    assert_eq!(opus.output_cents_per_1m, 2500);
}

#[test]
fn pricing_lookup_falls_back_to_defaults_for_unlisted_model() {
    // An operator table that lists ONE model still gets bundled coverage for
    // models it omits — the lookup falls back to the default table.
    let table = PricingTable {
        models: vec![ModelPrice {
            provider: "openai".into(),
            name: "gpt-4o".into(),
            input_cents_per_1m: 999, // operator override
            output_cents_per_1m: 999,
        }],
    };
    // Operator override wins for the model it lists.
    assert_eq!(table.lookup("openai", "gpt-4o").unwrap().input_cents_per_1m, 999);
    // A model NOT in the operator table falls back to the bundled default.
    let mini = table.lookup("openai", "gpt-4o-mini").expect("falls back to bundled gpt-4o-mini");
    assert_eq!(mini.input_cents_per_1m, 15);
    assert_eq!(mini.output_cents_per_1m, 60);
}

#[test]
fn pricing_default_table_covers_current_generation() {
    // Snapshot ~2026-12: Claude 5 and GPT-6.x Astra resolve to their own exact
    // rows, while 4.x point releases still resolve via the family glob.
    let table = PricingTable::default();

    let opus55 = table.lookup("anthropic", "claude-opus-5-5").expect("claude-opus-5-5 in defaults");
    assert_eq!(opus55.name, "claude-opus-5-5");
    assert_eq!((opus55.input_cents_per_1m, opus55.output_cents_per_1m), (400, 2000));

    let astra = table.lookup("openai", "gpt-6.3-astra").expect("gpt-6.3-astra in defaults");
    assert_eq!(astra.name, "gpt-6.3-astra");
    assert_eq!((astra.input_cents_per_1m, astra.output_cents_per_1m), (800, 4000));

    let opus48 = table.lookup("anthropic", "claude-opus-4-8").expect("claude-opus-4-8 via glob");
    assert_eq!(opus48.name, "claude-opus-4-*");
    assert_eq!((opus48.input_cents_per_1m, opus48.output_cents_per_1m), (500, 2500));
}
