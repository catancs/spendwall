//! In-memory baseline cache, read-only inline detection, and cooldown gating.

use std::collections::HashMap;
use std::sync::{Mutex, RwLock};
use std::time::Duration;

use spendwall_alerts::Severity;

use crate::ewma::Baseline;
use crate::{AnomalyKind, Detection};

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

/// Per-agent baselines: one event_cost series + 7 day-of-week daily_spend series.
#[derive(Debug, Clone, Default)]
pub struct AgentBaselines {
    pub event_cost: Baseline,
    pub daily_spend: [Baseline; 7],
}

pub struct AnomalyDetector {
    cfg: AnomalyCfg,
    baselines: RwLock<HashMap<String, AgentBaselines>>,
    cooldowns: Mutex<HashMap<(String, AnomalyKind), i64>>,
}

/// Map a z-score multiple to a severity. >=2x the threshold is Warning for the
/// inline detector; the tick promotes daily spikes to Critical at >=2x itself.
fn severity_for(z: f64, k: f64) -> Severity {
    if z >= 2.0 * k {
        Severity::Warning
    } else {
        Severity::Info
    }
}

impl AnomalyDetector {
    pub fn new(cfg: AnomalyCfg) -> Self {
        Self {
            cfg,
            baselines: RwLock::new(HashMap::new()),
            cooldowns: Mutex::new(HashMap::new()),
        }
    }

    pub fn cfg(&self) -> AnomalyCfg {
        self.cfg
    }

    /// Replace one agent's event_cost baseline (called by the tick after recompute).
    pub fn set_event_baseline(&self, agent_id: &str, b: Baseline) {
        let mut g = self.baselines.write().unwrap();
        g.entry(agent_id.to_string()).or_default().event_cost = b;
    }

    /// Replace one agent's day-of-week daily_spend baseline.
    pub fn set_daily_baseline(&self, agent_id: &str, dow: usize, b: Baseline) {
        if dow > 6 {
            return;
        }
        let mut g = self.baselines.write().unwrap();
        g.entry(agent_id.to_string()).or_default().daily_spend[dow] = b;
    }

    /// Read a copy of an agent's day-of-week daily_spend baseline (for the tick's
    /// intra-day check).
    pub fn daily_baseline(&self, agent_id: &str, dow: usize) -> Baseline {
        if dow > 6 {
            return Baseline::default();
        }
        self.baselines
            .read()
            .unwrap()
            .get(agent_id)
            .map(|ab| ab.daily_spend[dow])
            .unwrap_or_default()
    }

    /// Read-only hot-path check. `Some(Detection)` when `cost_cents` is an outlier
    /// for `agent_id`'s event_cost baseline. Never mutates the baseline (the tick
    /// owns updates). Returns `None` when disabled.
    pub fn check_event(&self, agent_id: &str, cost_cents: i64) -> Option<Detection> {
        if !self.cfg.enabled {
            return None;
        }
        let g = self.baselines.read().unwrap();
        let b = g.get(agent_id)?.event_cost;
        let z = b.flag_high(cost_cents as f64, self.cfg.sensitivity_k, self.cfg.min_observations)?;
        Some(Detection {
            kind: AnomalyKind::EventCost,
            severity: severity_for(z, self.cfg.sensitivity_k),
            observed_cents: cost_cents,
            baseline_mean_cents: b.mean.round() as i64,
            z_score: z,
            message: format!(
                "call cost {cost_cents}\u{a2} is {z:.1}\u{3c3} above agent's typical {:.0}\u{a2}",
                b.mean
            ),
        })
    }

    /// Cooldown gate. Returns true (and arms the cooldown) when no alert for
    /// `(agent_id, kind)` fired within `alert_cooldown_ms` of `now_ms`.
    pub fn should_alert(&self, agent_id: &str, kind: AnomalyKind, now_ms: i64) -> bool {
        let mut g = self.cooldowns.lock().unwrap();
        let key = (agent_id.to_string(), kind);
        match g.get(&key) {
            Some(&last) if now_ms - last < self.cfg.alert_cooldown_ms => false,
            _ => {
                g.insert(key, now_ms);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> AnomalyCfg {
        AnomalyCfg {
            enabled: true,
            ewma_alpha: 0.3,
            sensitivity_k: 3.0,
            min_observations: 20,
            alert_cooldown_ms: 3_600_000,
        }
    }

    fn warm_event_baseline() -> Baseline {
        let mut b = Baseline::default();
        let samples = [100.0, 110.0, 90.0, 105.0, 95.0, 100.0, 108.0, 92.0];
        for _ in 0..6 {
            for &s in &samples {
                b.update(s, 0.3);
            }
        }
        b
    }

    #[test]
    fn check_event_flags_clear_outlier() {
        let d = AnomalyDetector::new(cfg());
        d.set_event_baseline("agent-a", warm_event_baseline());
        let det = d.check_event("agent-a", 1000).expect("outlier");
        assert_eq!(det.kind, AnomalyKind::EventCost);
        assert!(det.z_score > 3.0);
        assert_eq!(det.observed_cents, 1000);
    }

    #[test]
    fn check_event_ignores_normal_cost() {
        let d = AnomalyDetector::new(cfg());
        d.set_event_baseline("agent-a", warm_event_baseline());
        assert!(d.check_event("agent-a", 103).is_none());
    }

    #[test]
    fn check_event_unknown_agent_is_none() {
        let d = AnomalyDetector::new(cfg());
        assert!(d.check_event("nobody", 9999).is_none());
    }

    #[test]
    fn disabled_detector_never_flags() {
        let mut c = cfg();
        c.enabled = false;
        let d = AnomalyDetector::new(c);
        d.set_event_baseline("agent-a", warm_event_baseline());
        assert!(d.check_event("agent-a", 1000).is_none());
    }

    #[test]
    fn cooldown_suppresses_repeat_alerts() {
        let d = AnomalyDetector::new(cfg());
        let t0 = 1_000_000_000_000;
        assert!(d.should_alert("agent-a", AnomalyKind::EventCost, t0));
        assert!(!d.should_alert("agent-a", AnomalyKind::EventCost, t0 + 600_000));
        assert!(d.should_alert("agent-a", AnomalyKind::EventCost, t0 + 3_660_000));
    }

    #[test]
    fn cooldown_is_per_agent_per_kind() {
        let d = AnomalyDetector::new(cfg());
        let t0 = 1_000_000_000_000;
        assert!(d.should_alert("a", AnomalyKind::EventCost, t0));
        assert!(d.should_alert("b", AnomalyKind::EventCost, t0));
        assert!(d.should_alert("a", AnomalyKind::DailySpend, t0));
    }
}
