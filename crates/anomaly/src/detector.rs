//! In-memory baseline cache + inline detection. Filled in by Task T67.

use std::time::Duration;

/// Resolved, config-agnostic detector tuning. The daemon maps
/// `spendwall_config::AnomalyDetectorCfg` into this so the crate never depends
/// on the config crate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnomalyCfg {
    pub enabled: bool,
    pub ewma_alpha: f64,
    pub sensitivity_k: f64,
    pub min_observations: u64,
    pub alert_cooldown_ms: i64,
}

impl AnomalyCfg {
    pub fn from_parts(
        enabled: bool,
        ewma_alpha: f64,
        sensitivity_k: f64,
        min_observations: u64,
        alert_cooldown: Duration,
    ) -> Self {
        Self {
            enabled,
            ewma_alpha,
            sensitivity_k,
            min_observations,
            alert_cooldown_ms: alert_cooldown.as_millis() as i64,
        }
    }
}

/// Shared detector state. Public surface frozen here; bodies in Task T67.
pub struct AnomalyDetector {
    _private: (),
}

impl AnomalyDetector {
    pub fn new(_cfg: AnomalyCfg) -> Self {
        Self { _private: () }
    }

    /// Read-only hot-path check: `Some(Detection)` if `cost_cents` is an outlier
    /// for `agent_id`'s event_cost baseline. Never mutates the baseline.
    pub fn check_event(&self, _agent_id: &str, _cost_cents: i64) -> Option<crate::Detection> {
        None
    }

    /// Cooldown gate for alert dispatch. `now_ms` is injected (epoch millis) so
    /// tests are deterministic. Returns true (and arms the cooldown) when no
    /// alert for `(agent_id, kind)` has fired within `alert_cooldown_ms`.
    pub fn should_alert(&self, _agent_id: &str, _kind: crate::AnomalyKind, _now_ms: i64) -> bool {
        false
    }
}
