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
