//! Unit tests for the proxy's advisory cost-outlier header decision.
//!
//! These exercise the pure `anthropic::anomaly_header_for` wrapper around the
//! detector's `check_event`, so the detection→header decision is verified
//! deterministically without driving a full mock-upstream request.

use spendwall_anomaly::{AnomalyCfg, AnomalyDetector, Baseline};
use std::time::Duration;

/// Warm a per-agent event-cost baseline with a mildly-noisy steady series so
/// `std > 0` and the baseline clears `min_observations`. Mirrors the EWMA
/// crate's own outlier-test fixture.
fn warm(detector: &AnomalyDetector, agent: &str) {
    let mut b = Baseline::default();
    for _ in 0..6 {
        for &s in &[100.0, 110.0, 90.0, 105.0, 95.0, 100.0, 108.0, 92.0] {
            b.update(s, 0.3);
        }
    }
    detector.set_event_baseline(agent, b);
}

#[test]
fn outlier_estimate_sets_header() {
    let d = AnomalyDetector::new(AnomalyCfg::from_parts(true, 0.3, 3.0, 20, Duration::from_secs(3600)));
    warm(&d, "agent-x");
    assert_eq!(crate::anthropic::anomaly_header_for(&d, "agent-x", 1000), Some("cost_outlier"));
}

#[test]
fn normal_estimate_no_header() {
    let d = AnomalyDetector::new(AnomalyCfg::from_parts(true, 0.3, 3.0, 20, Duration::from_secs(3600)));
    warm(&d, "agent-x");
    assert_eq!(crate::anthropic::anomaly_header_for(&d, "agent-x", 103), None);
}
