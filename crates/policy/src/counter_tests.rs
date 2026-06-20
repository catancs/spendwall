use super::counter::*;
use crate::types::{BudgetReset, Cap, Period};
use chrono::{TimeZone, Utc};
use spendwall_core::{Action, CapId, ScopePredicate};
use std::time::{Duration, Instant};

fn calendar_cap(reset: BudgetReset) -> Cap {
    Cap {
        id: CapId::parse("c").unwrap(),
        scope: ScopePredicate::default(),
        // Period is deliberately tiny + irrelevant for calendar window math.
        period: Period(Duration::from_secs(60)),
        limit_cents: 100_000,
        action: Action::Block,
        alert_channels: vec![],
        reset,
        team_id: None,
    }
}

#[test]
fn counter_sums_all_in_window() {
    let mut c = SpendWindowCounter::new();
    let now = Instant::now();
    c.push_at(50, now - Duration::from_secs(10));
    c.push_at(25, now - Duration::from_secs(5));
    assert_eq!(c.sum_in_window_at(Duration::from_secs(60), now), 75);
}

#[test]
fn counter_drops_old_entries() {
    let mut c = SpendWindowCounter::new();
    let now = Instant::now();
    c.push_at(100, now - Duration::from_secs(120));
    c.push_at(50, now - Duration::from_secs(10));
    assert_eq!(c.sum_in_window_at(Duration::from_secs(60), now), 50);
}

#[test]
fn counter_supports_optimistic_then_reconcile() {
    let mut c = SpendWindowCounter::new();
    let now = Instant::now();
    let key = c.push_at(100, now);
    c.reconcile(key, 88);
    assert_eq!(c.sum_in_window_at(Duration::from_secs(60), now), 88);
}

/// A Daily cap counts spend since the current UTC midnight and EXCLUDES spend
/// from before it. We pin a fixed wall-clock `now`, derive the day-window length
/// from the cap, then seed counter entries on either side of that boundary —
/// expressed as `Instant` offsets from the same `now` so the test is not flaky.
#[test]
fn daily_cap_excludes_spend_before_utc_midnight() {
    // 2026-06-15 06:00:00 UTC ⇒ 6h (21_600 s) into the day.
    let now_utc = Utc.with_ymd_and_hms(2026, 6, 15, 6, 0, 0).unwrap();
    let cap = calendar_cap(BudgetReset::Daily);
    let window = cap.window_len(now_utc);
    assert_eq!(window, Duration::from_secs(21_600), "6h since UTC midnight");

    let now = Instant::now();
    let mut c = SpendWindowCounter::new();
    // 1h ago (00:05 today) → inside today's window → counted.
    c.push_at(50, now - Duration::from_secs(3600));
    // 7h ago (23:00 *yesterday*) → before today's midnight → excluded.
    c.push_at(999, now - Duration::from_secs(7 * 3600));
    // right now → counted.
    c.push_at(25, now);

    assert_eq!(c.sum_in_window_at(window, now), 75, "yesterday's 999 must be excluded");
}

/// A Monthly cap counts spend since the 1st at 00:00 UTC and excludes earlier.
#[test]
fn monthly_cap_excludes_spend_before_the_first() {
    // 2026-06-02 00:00:00 UTC ⇒ exactly 1 day (86_400 s) into the month.
    let now_utc = Utc.with_ymd_and_hms(2026, 6, 2, 0, 0, 0).unwrap();
    let cap = calendar_cap(BudgetReset::Monthly);
    let window = cap.window_len(now_utc);
    assert_eq!(window, Duration::from_secs(86_400), "1 day since the 1st");

    let now = Instant::now();
    let mut c = SpendWindowCounter::new();
    // 12h ago (June 1, midday) → this month → counted.
    c.push_at(40, now - Duration::from_secs(12 * 3600));
    // 36h ago (May 31) → last month → excluded.
    c.push_at(888, now - Duration::from_secs(36 * 3600));

    assert_eq!(c.sum_in_window_at(window, now), 40, "last month's 888 must be excluded");
}
