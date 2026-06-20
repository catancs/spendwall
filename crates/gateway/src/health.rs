//! Per-member circuit breaker (passive) — pure, synchronous, unit-testable.
//!
//! State machine per (pool, member):
//! ```text
//!   Closed --(fail_threshold consecutive fails)--> Open(opened_at)
//!   Open   --(open_secs elapsed, next availability check)--> HalfOpen
//!   HalfOpen --(Ok)--> Closed
//!   HalfOpen --(Fail)--> Open(opened_at = now)
//!   any    --(Ok)--> Closed (fail count reset)
//! ```
//!
//! Time is taken via `std::time::Instant`. Every transition has a
//! `*_at(now: Instant)` seam so tests can inject elapsed time without sleeping;
//! the public methods delegate to those with `Instant::now()`.

use std::time::{Duration, Instant};

/// Observable health state of a single member. The string form is exposed in
/// `MemberStatus.state` ("closed" | "open" | "half_open").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open,
    HalfOpen,
}

impl CircuitState {
    pub fn as_str(&self) -> &'static str {
        match self {
            CircuitState::Closed => "closed",
            CircuitState::Open => "open",
            CircuitState::HalfOpen => "half_open",
        }
    }
}

/// Result of a single forward/probe attempt against a member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Fail,
}

/// Passive circuit breaker for one member. Cheap to clone-free mutate behind a
/// lock; holds no allocation.
#[derive(Debug)]
pub struct CircuitBreaker {
    state: CircuitState,
    consecutive_fails: u32,
    opened_at: Option<Instant>,
    fail_threshold: u32,
    open_secs: u64,
}

impl CircuitBreaker {
    pub fn new(fail_threshold: u32, open_secs: u64) -> Self {
        Self {
            state: CircuitState::Closed,
            consecutive_fails: 0,
            opened_at: None,
            // Guard against a zero threshold (would trip instantly on first fail
            // or never reset cleanly) — treat as 1.
            fail_threshold: fail_threshold.max(1),
            open_secs,
        }
    }

    pub fn state(&self) -> CircuitState {
        self.state
    }

    /// Whether a request may be routed to this member *right now*. An Open
    /// circuit becomes available again (transitioning to HalfOpen) once
    /// `open_secs` have elapsed since it opened — this is the open->half_open
    /// time gate, checked lazily at availability-check time.
    pub fn is_available(&mut self) -> bool {
        self.is_available_at(Instant::now())
    }

    pub fn is_available_at(&mut self, now: Instant) -> bool {
        match self.state {
            CircuitState::Closed | CircuitState::HalfOpen => true,
            CircuitState::Open => {
                let elapsed = self
                    .opened_at
                    .map(|t| now.saturating_duration_since(t))
                    .unwrap_or_default();
                if elapsed >= Duration::from_secs(self.open_secs) {
                    self.state = CircuitState::HalfOpen;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Feed the outcome of an attempt back into the breaker.
    pub fn record(&mut self, outcome: Outcome) {
        self.record_at(outcome, Instant::now());
    }

    pub fn record_at(&mut self, outcome: Outcome, now: Instant) {
        match outcome {
            Outcome::Ok => {
                // Any success closes the circuit and clears the fail streak.
                self.state = CircuitState::Closed;
                self.consecutive_fails = 0;
                self.opened_at = None;
            }
            Outcome::Fail => match self.state {
                CircuitState::HalfOpen => {
                    // A failed trial re-opens immediately.
                    self.state = CircuitState::Open;
                    self.opened_at = Some(now);
                    self.consecutive_fails = self.fail_threshold;
                }
                CircuitState::Open => {
                    // Already open; refresh the timer so the next half-open
                    // trial waits the full window again.
                    self.opened_at = Some(now);
                }
                CircuitState::Closed => {
                    self.consecutive_fails = self.consecutive_fails.saturating_add(1);
                    if self.consecutive_fails >= self.fail_threshold {
                        self.state = CircuitState::Open;
                        self.opened_at = Some(now);
                    }
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_to_open_after_threshold_fails() {
        let mut cb = CircuitBreaker::new(3, 60);
        let t0 = Instant::now();
        assert_eq!(cb.state(), CircuitState::Closed);
        cb.record_at(Outcome::Fail, t0);
        assert_eq!(cb.state(), CircuitState::Closed);
        cb.record_at(Outcome::Fail, t0);
        assert_eq!(cb.state(), CircuitState::Closed);
        cb.record_at(Outcome::Fail, t0);
        assert_eq!(cb.state(), CircuitState::Open);
    }

    #[test]
    fn ok_resets_fail_streak() {
        let mut cb = CircuitBreaker::new(3, 60);
        let t0 = Instant::now();
        cb.record_at(Outcome::Fail, t0);
        cb.record_at(Outcome::Fail, t0);
        cb.record_at(Outcome::Ok, t0);
        // Streak cleared; two more fails should NOT yet open.
        cb.record_at(Outcome::Fail, t0);
        cb.record_at(Outcome::Fail, t0);
        assert_eq!(cb.state(), CircuitState::Closed);
        cb.record_at(Outcome::Fail, t0);
        assert_eq!(cb.state(), CircuitState::Open);
    }

    #[test]
    fn open_member_unavailable_before_gate() {
        let mut cb = CircuitBreaker::new(1, 60);
        let t0 = Instant::now();
        cb.record_at(Outcome::Fail, t0);
        assert_eq!(cb.state(), CircuitState::Open);
        // 30s < 60s -> still unavailable, stays Open.
        assert!(!cb.is_available_at(t0 + Duration::from_secs(30)));
        assert_eq!(cb.state(), CircuitState::Open);
    }

    #[test]
    fn open_to_half_open_after_gate() {
        let mut cb = CircuitBreaker::new(1, 60);
        let t0 = Instant::now();
        cb.record_at(Outcome::Fail, t0);
        assert_eq!(cb.state(), CircuitState::Open);
        // 60s elapsed -> becomes available and HalfOpen.
        assert!(cb.is_available_at(t0 + Duration::from_secs(60)));
        assert_eq!(cb.state(), CircuitState::HalfOpen);
    }

    #[test]
    fn half_open_ok_closes() {
        let mut cb = CircuitBreaker::new(1, 60);
        let t0 = Instant::now();
        cb.record_at(Outcome::Fail, t0);
        assert!(cb.is_available_at(t0 + Duration::from_secs(60)));
        assert_eq!(cb.state(), CircuitState::HalfOpen);
        cb.record_at(Outcome::Ok, t0 + Duration::from_secs(61));
        assert_eq!(cb.state(), CircuitState::Closed);
    }

    #[test]
    fn half_open_fail_reopens_with_fresh_timer() {
        let mut cb = CircuitBreaker::new(1, 60);
        let t0 = Instant::now();
        cb.record_at(Outcome::Fail, t0);
        let gate1 = t0 + Duration::from_secs(60);
        assert!(cb.is_available_at(gate1));
        assert_eq!(cb.state(), CircuitState::HalfOpen);
        // Trial fails -> reopen, timer reset to gate1.
        cb.record_at(Outcome::Fail, gate1);
        assert_eq!(cb.state(), CircuitState::Open);
        // 30s after reopen -> still closed gate.
        assert!(!cb.is_available_at(gate1 + Duration::from_secs(30)));
        // Full window after reopen -> half open again.
        assert!(cb.is_available_at(gate1 + Duration::from_secs(60)));
        assert_eq!(cb.state(), CircuitState::HalfOpen);
    }

    #[test]
    fn zero_threshold_is_clamped_to_one() {
        let mut cb = CircuitBreaker::new(0, 60);
        let t0 = Instant::now();
        cb.record_at(Outcome::Fail, t0);
        assert_eq!(cb.state(), CircuitState::Open);
    }

    #[test]
    fn state_strings() {
        assert_eq!(CircuitState::Closed.as_str(), "closed");
        assert_eq!(CircuitState::Open.as_str(), "open");
        assert_eq!(CircuitState::HalfOpen.as_str(), "half_open");
    }
}
