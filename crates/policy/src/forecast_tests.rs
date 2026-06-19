use super::*;

#[test]
fn over_limit_is_status_over_with_no_eta() {
    // used >= limit ⇒ "over", no eta.
    let f = forecast_cap("c", "30d", 10_000, 12_000, 0);
    assert_eq!(f.status, "over");
    assert_eq!(f.eta_to_breach_secs, None);
}

#[test]
fn zero_used_is_on_track_with_zero_rate_no_eta() {
    let f = forecast_cap("c", "30d", 10_000, 0, 10_000);
    assert_eq!(f.status, "on_track");
    assert_eq!(f.rate_cents_per_day, 0);
    assert_eq!(f.eta_to_breach_secs, None);
    assert_eq!(f.pct_used, 0.0);
}

#[test]
fn high_burn_is_at_risk_with_some_eta() {
    // 30d period, used 7200 of 10000, remaining 2800.
    // rate = 7200 / (30*86400) cents/sec; eta = 2800 / rate.
    // eta = 2800/7200 * period_secs ≈ 0.389 * period < period ⇒ at_risk.
    let period_secs = 30 * 86_400;
    let f = forecast_cap("c", "30d", 10_000, 7_200, 2_800);
    assert_eq!(f.status, "at_risk");
    let eta = f.eta_to_breach_secs.expect("at_risk row must have an eta");
    assert!(eta <= period_secs, "eta {eta} should be <= period {period_secs}");
}

#[test]
fn rate_cents_per_day_rounds_to_integer() {
    // used=7200 over 30d ⇒ 240 cents/day exactly.
    let f = forecast_cap("c", "30d", 10_000, 7_200, 2_800);
    assert_eq!(f.rate_cents_per_day, 240);
}

#[test]
fn slow_burn_is_on_track_when_eta_exceeds_period() {
    // Very low usage relative to remaining ⇒ eta > period ⇒ on_track.
    let f = forecast_cap("c", "30d", 100_000, 10, 99_990);
    assert_eq!(f.status, "on_track");
    // eta is Some (rate > 0, remaining > 0) but beyond the window.
    assert!(f.eta_to_breach_secs.is_some());
}

#[test]
fn zero_limit_guard_is_on_track_no_panic() {
    let f = forecast_cap("c", "30d", 0, 500, 0);
    assert_eq!(f.status, "on_track");
    assert_eq!(f.pct_used, 0.0);
    assert_eq!(f.eta_to_breach_secs, None);
}

#[test]
fn malformed_period_falls_back_softly() {
    let f = forecast_cap("c", "not-a-period", 10_000, 5_000, 5_000);
    assert_eq!(f.status, "on_track");
    assert_eq!(f.rate_cents_per_day, 0);
    assert_eq!(f.eta_to_breach_secs, None);
}
