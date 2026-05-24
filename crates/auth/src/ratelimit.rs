//! Per-IP sliding-window login rate limiter (spec §7). In-memory.
//! Keys on the real peer IP (ConnectInfo). The test header fallback is honored
//! only when ConnectInfo is absent (oneshot/unit tests). X-Forwarded-For
//! handling for deployments behind a reverse proxy is a Docker sub-project
//! dependency.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Per-IP sliding-window rate limiter.
///
/// Only **failed** login attempts consume budget (spec §4.2: "5 fails / 15 min
/// / IP"). Successful logins do not record a failure, so a genuine user who
/// happens to share an IP with a brute-forcer is not locked out by their own
/// successes.
///
/// The map retains one entry per source IP address for the lifetime of the
/// process; entries for idle IPs are never evicted. This is acceptable for
/// the embedded single-binary use-case where the set of clients is small and
/// bounded. Eviction of stale entries and trusted `X-Forwarded-For` handling
/// (for deployments behind a reverse proxy) are deferred to the Docker
/// sub-project (see design §7).
pub struct RateLimiter {
    inner: Mutex<HashMap<IpAddr, Vec<Instant>>>,
    max: usize,
    window: Duration,
}

impl RateLimiter {
    pub fn new(max: usize, window_secs: u64) -> Self {
        Self { inner: Mutex::new(HashMap::new()), max, window: Duration::from_secs(window_secs) }
    }

    /// Check whether `ip` is currently under the failure limit. Read-only —
    /// does **not** consume budget. Returns `true` if the request is allowed
    /// (fewer than `max` failures in the window), `false` if rate-limited.
    pub fn check(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut g = self.inner.lock();
        let failures = g.entry(ip).or_default();
        failures.retain(|t| now.duration_since(*t) < self.window);
        failures.len() < self.max
    }

    /// Record one **failed** attempt for `ip`. Call this only after a login
    /// (or setup) attempt has been verified to have failed.
    pub fn record_failure(&self, ip: IpAddr) {
        let now = Instant::now();
        let mut g = self.inner.lock();
        let failures = g.entry(ip).or_default();
        failures.retain(|t| now.duration_since(*t) < self.window);
        failures.push(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn ip(n: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, n))
    }

    #[test]
    fn allows_up_to_max_then_blocks() {
        let rl = RateLimiter::new(5, 900);
        let a = ip(1);
        for _ in 0..5 {
            assert!(rl.check(a));
            rl.record_failure(a);
        }
        assert!(!rl.check(a)); // 6th blocked after 5 failures
                               // a different IP is unaffected
        assert!(rl.check(ip(2)));
    }

    #[test]
    fn window_expiry_resets() {
        // zero-second window ⇒ prior failures always expired
        let rl = RateLimiter::new(1, 0);
        let a = ip(3);
        assert!(rl.check(a));
        rl.record_failure(a);
        assert!(rl.check(a)); // prior failure already outside window
    }

    #[test]
    fn successes_do_not_consume_budget() {
        // Calling check() without record_failure() never depletes the budget.
        let rl = RateLimiter::new(2, 900);
        let a = ip(4);
        for _ in 0..10 {
            assert!(rl.check(a)); // many checks, no recorded failures
        }
        // One failure still leaves one slot.
        rl.record_failure(a);
        assert!(rl.check(a));
        // Second failure fills the bucket.
        rl.record_failure(a);
        assert!(!rl.check(a));
    }
}
