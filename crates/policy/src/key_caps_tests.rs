use super::*;
use spendwall_core::Action;

#[test]
fn valid_budget_materializes_scoped_cap() {
    let cap = key_budget_cap("ci", "30d", 10_000, "block").expect("valid budget");
    assert_eq!(cap.id.as_str(), "key_ci");
    assert_eq!(cap.scope.key_id.as_deref(), Some("ci"));
    assert_eq!(cap.limit_cents, 10_000);
    assert_eq!(cap.action, Action::Block);
    assert_eq!(cap.period, Period::parse("30d").unwrap());
    assert!(cap.alert_channels.is_empty());
}

#[test]
fn each_action_string_maps_to_its_variant() {
    assert_eq!(key_budget_cap("k", "1d", 1, "alert").unwrap().action, Action::Alert);
    assert_eq!(key_budget_cap("k", "1d", 1, "block").unwrap().action, Action::Block);
    assert_eq!(key_budget_cap("k", "1d", 1, "require_approval").unwrap().action, Action::RequireApproval);
}

#[test]
fn invalid_period_is_rejected() {
    assert!(matches!(key_budget_cap("ci", "30x", 10_000, "block"), Err(PolicyError::InvalidPeriod(_))));
}

#[test]
fn invalid_action_is_rejected() {
    assert!(matches!(key_budget_cap("ci", "30d", 10_000, "nuke"), Err(PolicyError::InvalidAction(_))));
}

#[test]
fn non_positive_limit_is_rejected() {
    assert!(matches!(key_budget_cap("ci", "30d", 0, "block"), Err(PolicyError::InvalidLimit(_))));
    assert!(matches!(key_budget_cap("ci", "30d", -5, "block"), Err(PolicyError::InvalidLimit(_))));
}

#[test]
fn key_id_not_usable_as_cap_id_is_rejected() {
    // The cap id is `key_<id>`; a key id with characters outside the id charset
    // (a-z A-Z 0-9 _ -) can't form a valid CapId, so the budget can't materialize.
    assert!(matches!(key_budget_cap("a:b", "30d", 10_000, "block"), Err(PolicyError::InvalidKeyId(_))));
    assert!(matches!(key_budget_cap("a b", "30d", 10_000, "block"), Err(PolicyError::InvalidKeyId(_))));
}
