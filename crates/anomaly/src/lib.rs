//! Spendwall spend-anomaly detector.
//!
//! Two complementary detectors sharing one in-memory per-agent baseline cache:
//!   - per-event cost outlier  — inline, read-only (`AnomalyDetector::check_event`)
//!   - daily-spend seasonal spike — background tick (`tick::run_tick`)
//!
//! The statistical model is EWMA mean + variance with day-of-week seasonal
//! buckets for the daily detector. Detection is ADVISORY: it never blocks a
//! request and never alters a `PolicyDecision`.

pub mod baselines;
pub mod detector;
pub mod ewma;
pub mod tick;

pub use detector::{AnomalyCfg, AnomalyDetector};
pub use ewma::Baseline;

use serde::{Deserialize, Serialize};
use spendwall_alerts::Severity;

/// Which detector produced a finding. Serialized snake_case to match the DB
/// `kind` column and the wire advisory field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyKind {
    EventCost,
    DailySpend,
}

impl AnomalyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AnomalyKind::EventCost => "event_cost",
            AnomalyKind::DailySpend => "daily_spend",
        }
    }
}

/// A single detected anomaly — produced by either detector, consumed by the
/// alert/panel/persistence sites.
#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub kind: AnomalyKind,
    pub severity: Severity,
    pub observed_cents: i64,
    pub baseline_mean_cents: i64,
    pub z_score: f64,
    pub message: String,
}
