use super::types::*;
use spendwall_core::{Action, CapId, ScopePredicate};
use std::time::Duration;

#[test]
fn cap_period_parses_humanized_strings() {
    assert_eq!(Period::parse("1h").unwrap(), Period(Duration::from_secs(3600)));
    assert_eq!(Period::parse("24h").unwrap(), Period(Duration::from_secs(86_400)));
    assert_eq!(Period::parse("7d").unwrap(), Period(Duration::from_secs(7 * 86_400)));
    assert_eq!(Period::parse("30d").unwrap(), Period(Duration::from_secs(30 * 86_400)));
    assert!(Period::parse("foo").is_err());
}

#[test]
fn cap_serializes_round_trip() {
    let cap = Cap {
        id: CapId::parse("monthly").unwrap(),
        scope: ScopePredicate::default(),
        period: Period(Duration::from_secs(30 * 86_400)),
        limit_cents: 50_000,
        action: Action::Block,
        alert_channels: vec!["slack-default".into()],
    };
    let s = serde_json::to_string(&cap).unwrap();
    let back: Cap = serde_json::from_str(&s).unwrap();
    assert_eq!(cap.id, back.id);
    assert_eq!(cap.limit_cents, back.limit_cents);
}

#[test]
fn policy_state_default_is_empty() {
    let s = PolicyState::default();
    assert!(s.caps.is_empty());
    // `assert!(!x)` not `assert_eq!(x, false)` — the latter trips
    // clippy::bool_assert_comparison under `-D warnings`.
    assert!(!s.kill_switch_global);
}
