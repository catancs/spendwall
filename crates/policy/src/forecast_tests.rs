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

#[test]
fn forecast_cap_delegates_to_rolling_horizon() {
    // The legacy entry point == calendar variant with no reset horizon.
    let rolling = forecast_cap("c", "30d", 10_000, 7_200, 2_800);
    let none = forecast_cap_calendar("c", "30d", 10_000, 7_200, 2_800, None);
    assert_eq!(rolling.status, none.status);
    assert_eq!(rolling.eta_to_breach_secs, none.eta_to_breach_secs);
}

#[test]
fn calendar_horizon_bounds_at_risk_to_time_until_reset() {
    // period is 30d, but this is a Daily cap with only 100s until reset.
    // used=7200/10000 over 30d ⇒ eta-to-breach is ~0.389*30d ≈ 1.0e6 s, which is
    // <= the 30d *period* horizon (would be at_risk in rolling mode) but FAR
    // beyond the 100s reset horizon ⇒ on_track for the calendar cap.
    let eta_period = forecast_cap_calendar("c", "30d", 10_000, 7_200, 2_800, Some(30 * 86_400));
    assert_eq!(eta_period.status, "at_risk");

    let near_reset = forecast_cap_calendar("c", "30d", 10_000, 7_200, 2_800, Some(100));
    assert_eq!(near_reset.status, "on_track", "breach lands after the reset ⇒ not at_risk");
    // eta itself is unchanged — only the status classification shifts.
    assert_eq!(near_reset.eta_to_breach_secs, eta_period.eta_to_breach_secs);
}

#[test]
fn calendar_at_risk_when_breach_precedes_reset() {
    // period 1h (3600s), used 9000/10000 ⇒ rate = 9000/3600 = 2.5 c/s,
    // eta = remaining/rate = 1000/2.5 = 400 s ⇒ well within the 3600s reset
    // horizon ⇒ at_risk.
    let f = forecast_cap_calendar("c", "1h", 10_000, 9_000, 1_000, Some(3_600));
    assert_eq!(f.status, "at_risk");
    assert_eq!(f.eta_to_breach_secs, Some(400));
}
