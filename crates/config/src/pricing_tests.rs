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
            input_cents_per_1k: 250,
            output_cents_per_1k: 1000,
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
            input_cents_per_1k: 250,
            output_cents_per_1k: 1000,
        }],
    });
    post_barrier.wait().await;
    t1.await.unwrap();
    t2.await.unwrap();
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
