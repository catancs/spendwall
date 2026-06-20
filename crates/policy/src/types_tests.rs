use super::types::*;
use chrono::{TimeZone, Utc};
use spendwall_core::{Action, CapId, ScopePredicate};
use std::time::Duration;

/// Build a cap with a given reset mode. `period` is 1h (irrelevant for the
/// calendar variants' window math — that's the whole point).
fn cap_with_reset(reset: BudgetReset) -> Cap {
    Cap {
        id: CapId::parse("c").unwrap(),
        scope: ScopePredicate::default(),
        period: Period(Duration::from_secs(3600)),
        limit_cents: 10_000,
        action: Action::Block,
        alert_channels: vec![],
        reset,
        team_id: None,
    }
}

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
        reset: BudgetReset::Rolling,
        team_id: Some(7),
    };
    let s = serde_json::to_string(&cap).unwrap();
    let back: Cap = serde_json::from_str(&s).unwrap();
    assert_eq!(cap.id, back.id);
    assert_eq!(cap.limit_cents, back.limit_cents);
    assert_eq!(back.team_id, Some(7), "team_id round-trips through serde");

    // A cap with no team_id omits the field on the wire (skip_serializing_if) and
    // deserializes back to None (serde default) — keeps caps.toml back-compatible.
    let global = Cap { team_id: None, ..cap };
    let gs = serde_json::to_string(&global).unwrap();
    assert!(!gs.contains("team_id"), "team_id is omitted when None");
    let gback: Cap = serde_json::from_str(&gs).unwrap();
    assert_eq!(gback.team_id, None);
}

#[test]
fn policy_state_default_is_empty() {
    let s = PolicyState::default();
    assert!(s.caps.is_empty());
    // `assert!(!x)` not `assert_eq!(x, false)` — the latter trips
    // clippy::bool_assert_comparison under `-D warnings`.
    assert!(!s.kill_switch_global);
}

#[test]
fn budget_reset_default_is_rolling() {
    assert_eq!(BudgetReset::default(), BudgetReset::Rolling);
}

#[test]
fn cap_reset_omitted_defaults_to_rolling() {
    // A pre-existing caps.toml entry (no `reset` key) must still deserialize.
    let cap: Cap =
        toml::from_str("id = \"c\"\nperiod = \"1d\"\nlimit_cents = 5000\naction = \"block\"\n").unwrap();
    assert_eq!(cap.reset, BudgetReset::Rolling);
}

#[test]
fn cap_reset_parses_snake_case() {
    for (s, want) in [
        ("daily", BudgetReset::Daily),
        ("weekly", BudgetReset::Weekly),
        ("monthly", BudgetReset::Monthly),
        ("rolling", BudgetReset::Rolling),
    ] {
        let cap: Cap = toml::from_str(&format!(
            "id = \"c\"\nperiod = \"1d\"\nlimit_cents = 5000\naction = \"block\"\nreset = \"{s}\"\n"
        ))
        .unwrap();
        assert_eq!(cap.reset, want, "reset = {s:?}");
    }
}

#[test]
fn rolling_window_len_is_exactly_period() {
    let cap = cap_with_reset(BudgetReset::Rolling);
    // `now` is irrelevant for rolling — the length is always `period`.
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 13, 47, 5).unwrap();
    assert_eq!(cap.window_len(now), Duration::from_secs(3600));
    // Rolling never resets as a step.
    assert_eq!(cap.secs_until_reset(now), None);
}

#[test]
fn daily_window_len_is_seconds_since_utc_midnight() {
    let cap = cap_with_reset(BudgetReset::Daily);
    // 13:47:05 UTC ⇒ 13*3600 + 47*60 + 5 = 49_625 s since 00:00:00.
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 13, 47, 5).unwrap();
    assert_eq!(cap.window_len(now), Duration::from_secs(49_625));
    // ...and the next reset is the remaining seconds in the day.
    assert_eq!(cap.secs_until_reset(now), Some(86_400 - 49_625));
}

#[test]
fn monthly_window_len_is_seconds_since_the_first() {
    let cap = cap_with_reset(BudgetReset::Monthly);
    // 2026-06-03 00:00:30 UTC ⇒ 2 full days + 30 s since 2026-06-01 00:00:00.
    let now = Utc.with_ymd_and_hms(2026, 6, 3, 0, 0, 30).unwrap();
    assert_eq!(cap.window_len(now), Duration::from_secs(2 * 86_400 + 30));
}

#[test]
fn monthly_secs_until_reset_handles_year_rollover() {
    let cap = cap_with_reset(BudgetReset::Monthly);
    // Dec 31 23:59:00 UTC ⇒ next reset is Jan 1 00:00:00, i.e. 60 s away.
    let now = Utc.with_ymd_and_hms(2026, 12, 31, 23, 59, 0).unwrap();
    assert_eq!(cap.secs_until_reset(now), Some(60));
}

#[test]
fn weekly_window_len_counts_from_monday_midnight() {
    let cap = cap_with_reset(BudgetReset::Weekly);
    // 2026-06-15 is a Monday; 2026-06-17 is the Wednesday of that ISO week.
    // Wed 12:00:00 ⇒ 2 days + 12 h since Monday 00:00:00.
    let now = Utc.with_ymd_and_hms(2026, 6, 17, 12, 0, 0).unwrap();
    assert_eq!(now.format("%A").to_string(), "Wednesday");
    assert_eq!(cap.window_len(now), Duration::from_secs(2 * 86_400 + 12 * 3600));
}
