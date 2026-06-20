use super::{LimitKind, RateLimitDecision, RateLimiter};
use crate::ratelimits_file::RateLimit;
use spendwall_core::{ScopeAxes, ScopePredicate};
use std::time::{Duration, Instant};

fn axes(agent: &str, provider: &str, model: &str, key_id: Option<&str>) -> ScopeAxes {
    ScopeAxes {
        agent_id: agent.into(),
        provider: provider.into(),
        model: model.into(),
        app: None,
        key_id: key_id.map(str::to_string),
        tags: Default::default(),
    }
}

fn rule(id: &str, window_secs: u64, max_requests: Option<u64>, max_tokens: Option<u64>) -> RateLimit {
    RateLimit { id: id.into(), scope: ScopePredicate::default(), window_secs, max_requests, max_tokens }
}

#[test]
fn rpm_breach_blocks_n_plus_first_request() {
    // 3 requests / 60s window, global scope.
    let limiter = RateLimiter::new(vec![rule("rpm", 60, Some(3), None)]);
    let ax = axes("a", "anthropic", "claude-3", None);
    let t0 = Instant::now();
    for i in 0..3 {
        assert_eq!(
            limiter.check(&ax, 0, 0, t0 + Duration::from_millis(i)),
            RateLimitDecision::Allowed,
            "request {i} should be allowed"
        );
    }
    // The 4th request within the window is denied on the requests axis.
    match limiter.check(&ax, 0, 0, t0 + Duration::from_millis(10)) {
        RateLimitDecision::Denied { id, which, .. } => {
            assert_eq!(id, "rpm");
            assert_eq!(which, LimitKind::Requests);
        }
        other => panic!("expected Denied, got {other:?}"),
    }
}

#[test]
fn tpm_breach_blocks_when_tokens_exceed() {
    // 1000 tokens / 60s. Requests are unlimited.
    let limiter = RateLimiter::new(vec![rule("tpm", 60, None, Some(1000))]);
    let ax = axes("a", "anthropic", "claude-3", None);
    let t0 = Instant::now();
    // 600 + 600 = 1200 > 1000: first 600 allowed, second 600 denied.
    assert_eq!(limiter.check(&ax, 400, 200, t0), RateLimitDecision::Allowed);
    match limiter.check(&ax, 400, 200, t0 + Duration::from_secs(1)) {
        RateLimitDecision::Denied { id, which, .. } => {
            assert_eq!(id, "tpm");
            assert_eq!(which, LimitKind::Tokens);
        }
        other => panic!("expected Denied (tokens), got {other:?}"),
    }
    // A small request that fits in the remaining budget still passes.
    assert_eq!(limiter.check(&ax, 100, 100, t0 + Duration::from_secs(2)), RateLimitDecision::Allowed);
}

#[test]
fn single_request_over_token_limit_is_denied() {
    let limiter = RateLimiter::new(vec![rule("tpm", 60, None, Some(500))]);
    let ax = axes("a", "anthropic", "claude-3", None);
    let t0 = Instant::now();
    assert!(limiter.check(&ax, 600, 0, t0).is_denied());
}

#[test]
fn window_expiry_lets_requests_through_again() {
    let limiter = RateLimiter::new(vec![rule("rpm", 10, Some(2), None)]);
    let ax = axes("a", "anthropic", "claude-3", None);
    let t0 = Instant::now();
    assert_eq!(limiter.check(&ax, 0, 0, t0), RateLimitDecision::Allowed);
    assert_eq!(limiter.check(&ax, 0, 0, t0 + Duration::from_secs(1)), RateLimitDecision::Allowed);
    // 3rd within the 10s window is denied.
    assert!(limiter.check(&ax, 0, 0, t0 + Duration::from_secs(2)).is_denied());
    // After the window fully passes, the early samples expire and a request
    // is admitted again. (Sample at t0 expires at t0+10s; <= cutoff is pruned.)
    assert_eq!(
        limiter.check(&ax, 0, 0, t0 + Duration::from_secs(11)),
        RateLimitDecision::Allowed,
        "after window expiry the request should pass"
    );
}

#[test]
fn retry_after_reflects_oldest_sample_expiry() {
    let limiter = RateLimiter::new(vec![rule("rpm", 60, Some(1), None)]);
    let ax = axes("a", "anthropic", "claude-3", None);
    let t0 = Instant::now();
    assert_eq!(limiter.check(&ax, 0, 0, t0), RateLimitDecision::Allowed);
    // 20s later, the single sample expires in 40s.
    match limiter.check(&ax, 0, 0, t0 + Duration::from_secs(20)) {
        RateLimitDecision::Denied { retry_after_secs, .. } => assert_eq!(retry_after_secs, 40),
        other => panic!("expected Denied, got {other:?}"),
    }
}

#[test]
fn scope_key_id_only_affects_that_key() {
    // Rule scoped to key_id="*" (matches any key, but buckets per concrete key).
    let mut r = rule("per-key", 60, Some(1), None);
    r.scope = ScopePredicate { key_id: Some("*".into()), ..Default::default() };
    let limiter = RateLimiter::new(vec![r]);
    let t0 = Instant::now();
    let key_a = axes("agent", "anthropic", "claude-3", Some("k_a"));
    let key_b = axes("agent", "anthropic", "claude-3", Some("k_b"));
    // key_a's first request is allowed, second is denied (max 1 in its bucket).
    assert_eq!(limiter.check(&key_a, 0, 0, t0), RateLimitDecision::Allowed);
    assert!(limiter.check(&key_a, 0, 0, t0 + Duration::from_secs(1)).is_denied());
    // key_b's FIRST request must still be allowed — its bucket is independent
    // and untouched by key_a's breach.
    assert_eq!(
        limiter.check(&key_b, 0, 0, t0 + Duration::from_secs(2)),
        RateLimitDecision::Allowed,
        "key_b must be unaffected by key_a's breach"
    );
    // ...and key_b's second is then denied on its own bucket.
    assert!(limiter.check(&key_b, 0, 0, t0 + Duration::from_secs(3)).is_denied());
}

#[test]
fn rule_scoped_to_specific_key_does_not_match_other_keys() {
    // Rule bound to a concrete key id: only that key is limited; others bypass.
    let mut r = rule("only-k1", 60, Some(1), None);
    r.scope = ScopePredicate { key_id: Some("k1".into()), ..Default::default() };
    let limiter = RateLimiter::new(vec![r]);
    let t0 = Instant::now();
    let k1 = axes("agent", "anthropic", "claude-3", Some("k1"));
    let k2 = axes("agent", "anthropic", "claude-3", Some("k2"));
    assert_eq!(limiter.check(&k1, 0, 0, t0), RateLimitDecision::Allowed);
    assert!(limiter.check(&k1, 0, 0, t0 + Duration::from_secs(1)).is_denied());
    // k2 doesn't match the rule at all → always allowed, no bucket pressure.
    for i in 0..5 {
        assert_eq!(limiter.check(&k2, 0, 0, t0 + Duration::from_secs(2 + i)), RateLimitDecision::Allowed);
    }
}

#[test]
fn most_restrictive_wins_across_two_matching_rules() {
    // Two global rules: a generous TPM and a tight RPM. The tight one denies.
    let limiter = RateLimiter::new(vec![
        rule("loose-tpm", 60, None, Some(1_000_000)),
        rule("tight-rpm", 60, Some(1), None),
    ]);
    let ax = axes("a", "anthropic", "claude-3", None);
    let t0 = Instant::now();
    assert_eq!(limiter.check(&ax, 10, 10, t0), RateLimitDecision::Allowed);
    match limiter.check(&ax, 10, 10, t0 + Duration::from_secs(1)) {
        RateLimitDecision::Denied { id, which, .. } => {
            assert_eq!(id, "tight-rpm");
            assert_eq!(which, LimitKind::Requests);
        }
        other => panic!("expected Denied by tight-rpm, got {other:?}"),
    }
}

#[test]
fn deny_does_not_consume_budget_on_other_matching_rules() {
    // If a request is denied by rule B, rule A must NOT have recorded it.
    let limiter = RateLimiter::new(vec![
        rule("a-rpm", 60, Some(5), None), // generous
        rule("b-rpm", 60, Some(1), None), // tight — denies the 2nd request
    ]);
    let ax = axes("a", "anthropic", "claude-3", None);
    let t0 = Instant::now();
    assert_eq!(limiter.check(&ax, 0, 0, t0), RateLimitDecision::Allowed); // both record 1
                                                                          // 2nd request: denied by b-rpm. a-rpm must not have recorded it.
    assert!(limiter.check(&ax, 0, 0, t0 + Duration::from_secs(1)).is_denied());
    assert!(limiter.check(&ax, 0, 0, t0 + Duration::from_secs(2)).is_denied());
    // a-rpm has only 1 sample, so if we drop b-rpm, 4 more should pass.
    limiter.replace_rules(vec![rule("a-rpm", 60, Some(5), None)]);
    // a-rpm kept its single sample (id survived). 4 more requests fit under 5.
    for i in 0..4 {
        assert_eq!(
            limiter.check(&ax, 0, 0, t0 + Duration::from_secs(3 + i)),
            RateLimitDecision::Allowed,
            "request {i} after dropping b-rpm should pass (a-rpm only recorded 1)"
        );
    }
    assert!(limiter.check(&ax, 0, 0, t0 + Duration::from_secs(20)).is_denied());
}

#[test]
fn empty_rules_always_allow() {
    let limiter = RateLimiter::new(vec![]);
    let ax = axes("a", "anthropic", "claude-3", None);
    let t0 = Instant::now();
    for i in 0..1000 {
        assert_eq!(limiter.check(&ax, 1000, 1000, t0 + Duration::from_millis(i)), RateLimitDecision::Allowed);
    }
    assert_eq!(limiter.bucket_count(), 0);
}

#[test]
fn prune_idle_reclaims_quiet_buckets() {
    let mut r = rule("per-key", 10, Some(100), None);
    r.scope = ScopePredicate { key_id: Some("*".into()), ..Default::default() };
    let limiter = RateLimiter::new(vec![r]);
    let t0 = Instant::now();
    limiter.check(&axes("a", "p", "m", Some("k1")), 0, 0, t0);
    limiter.check(&axes("a", "p", "m", Some("k2")), 0, 0, t0);
    assert_eq!(limiter.bucket_count(), 2);
    // 5s later both buckets are still in-window.
    limiter.prune_idle(t0 + Duration::from_secs(5));
    assert_eq!(limiter.bucket_count(), 2);
    // 11s later both are idle past the 10s window → reclaimed.
    limiter.prune_idle(t0 + Duration::from_secs(11));
    assert_eq!(limiter.bucket_count(), 0);
}

#[test]
fn replace_rules_drops_buckets_for_removed_rules() {
    let limiter = RateLimiter::new(vec![rule("r1", 60, Some(10), None), rule("r2", 60, Some(10), None)]);
    let ax = axes("a", "p", "m", None);
    let t0 = Instant::now();
    limiter.check(&ax, 0, 0, t0); // creates a bucket for r1 and r2
    assert_eq!(limiter.bucket_count(), 2);
    limiter.replace_rules(vec![rule("r1", 60, Some(10), None)]);
    // r2's bucket is gone; r1's survives.
    assert_eq!(limiter.bucket_count(), 1);
}
