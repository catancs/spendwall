use super::decision::*;
use crate::ids::CapId;

#[test]
fn decision_default_is_allowed() {
    let d = PolicyDecision::default();
    assert!(matches!(d, PolicyDecision::Allowed { .. }));
}

#[test]
fn decision_with_alert_accumulates() {
    let cap = CapId::parse("c1").unwrap();
    let d = PolicyDecision::default().with_alert(cap.clone());
    let alerts = d.alert_caps();
    assert_eq!(alerts, &[cap]);
}

#[test]
fn decision_blocked_carries_cap_and_amounts() {
    let cap = CapId::parse("monthly").unwrap();
    let d = PolicyDecision::blocked(cap.clone(), 12_500, 10_000);
    if let PolicyDecision::Blocked { cap_id, projected_cents, limit_cents, .. } = d {
        assert_eq!(cap_id, cap);
        assert_eq!(projected_cents, 12_500);
        assert_eq!(limit_cents, 10_000);
    } else {
        panic!("expected Blocked");
    }
}

#[test]
fn decision_with_approval_required_upgrades() {
    let cap = CapId::parse("expensive").unwrap();
    let d = PolicyDecision::default().with_approval_required(cap.clone());
    assert!(matches!(d, PolicyDecision::ApprovalRequired { .. }));
    assert_eq!(d.approval_caps(), &[cap]);
}

#[test]
fn outcome_serializes_snake_case() {
    assert_eq!(serde_json::to_string(&Outcome::ClientCancelled).unwrap(), "\"client_cancelled\"");
    assert_eq!(serde_json::to_string(&Outcome::UpstreamError).unwrap(), "\"upstream_error\"");
}

#[test]
fn action_round_trip_serde() {
    for a in [Action::Alert, Action::Block, Action::RequireApproval] {
        let s = serde_json::to_string(&a).unwrap();
        let back: Action = serde_json::from_str(&s).unwrap();
        assert_eq!(a as u8, back as u8);
    }
}

#[test]
fn decision_with_alert_deduplicates() {
    // Calling with_alert twice with the same cap must not produce duplicates;
    // the dedup guard inside with_alert is load-bearing for downstream callers
    // that fan-out alerts from multiple cap evaluations.
    let cap = CapId::parse("c1").unwrap();
    let d = PolicyDecision::default().with_alert(cap.clone()).with_alert(cap.clone());
    assert_eq!(d.alert_caps(), &[cap]);
}

#[test]
fn crosses_when_projected_lands_at_threshold() {
    // limit=100, used=70, delta=10 → projected=80 (exactly 80%).
    // `>=` boundary in `now_at_or_above` means an exact landing counts.
    assert!(crosses_approaching(70, 10, 100));
}

#[test]
fn crosses_when_projected_lands_above_threshold() {
    assert!(crosses_approaching(70, 15, 100));
}

#[test]
fn does_not_fire_when_used_was_already_at_or_above_threshold() {
    // 80% → 90%: not a *first* crossing.
    assert!(!crosses_approaching(80, 10, 100));
    // 85% → 95%: ditto. The "fire once" property — pinned so we don't
    // accidentally regress to firing on every request once you're past 80%.
    assert!(!crosses_approaching(85, 10, 100));
}

#[test]
fn does_not_fire_when_projected_stays_below_threshold() {
    assert!(!crosses_approaching(50, 10, 100));
}

#[test]
fn invalid_limit_is_no_op() {
    assert!(!crosses_approaching(70, 10, 0));
    assert!(!crosses_approaching(70, 10, -100));
}

#[test]
fn fixed_point_avoids_floating_rounding() {
    // limit_cents = 12345 (i.e. $123.45). 80% threshold is 9876
    // (12345 * 80 / 100 = 9876). used=9875 (under), projected 9876
    // (exactly the threshold) → fires. Pinning this so a future
    // "let's just use f64" refactor breaks visibly here.
    assert!(crosses_approaching(9875, 1, 12345));
    // used=9876 (already at threshold) → does NOT fire on next request.
    assert!(!crosses_approaching(9876, 1, 12345));
}

#[test]
fn saturating_arithmetic_does_not_panic_on_overflow() {
    // Constructed to overflow i64 if computed naively. We only care
    // that it doesn't panic — the answer for these astronomical values
    // is allowed to be either true or false, but the function must
    // return rather than crash the policy evaluator.
    let _ = crosses_approaching(i64::MAX / 2, i64::MAX / 2, i64::MAX);
}

#[test]
fn decision_with_approaching_accumulates_and_dedups() {
    // Same dedup guarantee as with_alert — important because the
    // evaluator may visit the same cap via two scope axes (e.g. an org
    // cap that also matches because of a tag).
    let cap = CapId::parse("c1").unwrap();
    let d = PolicyDecision::default().with_approaching(cap.clone()).with_approaching(cap.clone());
    assert_eq!(d.approaching_caps(), &[cap]);
}

#[test]
fn decision_blocked_is_terminal_for_approval() {
    // Blocked is a terminal state: with_approval_required must drop the
    // incoming cap and return Blocked unchanged. is_approval_required must
    // return false in this case.
    let cap_block = CapId::parse("monthly").unwrap();
    let cap_approval = CapId::parse("manual_review").unwrap();
    let d = PolicyDecision::blocked(cap_block.clone(), 12_500, 10_000).with_approval_required(cap_approval);
    if let PolicyDecision::Blocked { cap_id, .. } = &d {
        assert_eq!(cap_id, &cap_block);
    } else {
        panic!("expected Blocked to remain Blocked");
    }
    assert!(d.is_blocked());
    assert!(!d.is_approval_required());
}
