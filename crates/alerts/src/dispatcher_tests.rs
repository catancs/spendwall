//! Tests for `AlertDispatcher` and the `backoff_delay` math.

use crate::dispatcher::{backoff_delay, DispatcherConfig};
use std::time::Duration;

#[test]
fn backoff_grows_exponentially_capped_at_max() {
    let cfg = DispatcherConfig {
        max_attempts: 8,
        base: Duration::from_millis(100),
        max: Duration::from_secs(8),
    };
    assert_eq!(backoff_delay(0, &cfg), Duration::from_millis(100));
    assert_eq!(backoff_delay(1, &cfg), Duration::from_millis(200));
    assert_eq!(backoff_delay(2, &cfg), Duration::from_millis(400));
    assert_eq!(backoff_delay(3, &cfg), Duration::from_millis(800));
    assert_eq!(backoff_delay(4, &cfg), Duration::from_millis(1600));
    assert_eq!(backoff_delay(5, &cfg), Duration::from_millis(3200));
    assert_eq!(backoff_delay(6, &cfg), Duration::from_millis(6400));
    // capped at 8s
    assert_eq!(backoff_delay(7, &cfg), Duration::from_secs(8));
    assert_eq!(backoff_delay(99, &cfg), Duration::from_secs(8));
}
