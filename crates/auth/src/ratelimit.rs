//! Per-IP sliding-window login rate limiter (spec §7). In-memory.
//! Known deferral: behind a reverse proxy this keys on the proxy IP; the
//! Docker sub-project will add trusted X-Forwarded-For handling.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Per-IP sliding-window rate limiter.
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

    /// Record an attempt from `ip`. Returns true if it is allowed (i.e. the
    /// count within the window is at or below `max`), false if rate-limited.
    pub fn check_and_record(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut g = self.inner.lock();
        let attempts = g.entry(ip).or_default();
        attempts.retain(|t| now.duration_since(*t) < self.window);
        if attempts.len() >= self.max {
            return false;
        }
        attempts.push(now);
        true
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
            assert!(rl.check_and_record(a));
        }
        assert!(!rl.check_and_record(a)); // 6th blocked
        // a different IP is unaffected
        assert!(rl.check_and_record(ip(2)));
    }

    #[test]
    fn window_expiry_resets() {
        // zero-second window ⇒ prior attempts always expired
        let rl = RateLimiter::new(1, 0);
        let a = ip(3);
        assert!(rl.check_and_record(a));
        assert!(rl.check_and_record(a)); // prior attempt already outside window
    }
}
