use super::counter::*;
use std::time::{Duration, Instant};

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
    c.push_at(50,  now - Duration::from_secs(10));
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
