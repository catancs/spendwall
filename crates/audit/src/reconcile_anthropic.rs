//! AnthropicReconciler — sanity-check pass for `provider = 'anthropic'`.
//!
//! Anthropic does NOT expose a per-request usage endpoint indexed by the
//! `request_id` we capture in the proxy. The Messages API only echoes
//! `usage` on the original response, which we already parse at request
//! time. So this reconciler can't actually backfill a missing
//! `actual_cost_cents` post-facto.
//!
//! What it CAN do is detect rows the proxy never finished writing usage
//! for (e.g. the SSE stream was cancelled before the `message_stop`
//! event). After `grace_period`, any row with provider='anthropic' and
//! `actual_cost_cents IS NULL` is suspicious — we surface one drift alert
//! per stale row so operators can investigate, and log a warning.

use crate::reconcile::{ReconcileOutcome, Reconciler};
use crate::AuditPool;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use std::time::Duration;
use tracing::warn;

pub struct AnthropicReconciler {
    grace_period: Duration,
    /// Drift threshold in percent. Stored for symmetry with the OpenAI
    /// reconciler; not currently used because Anthropic has no truth
    /// source to compare against.
    _drift_pct: u32,
}

impl AnthropicReconciler {
    pub fn new(grace_period: Duration, drift_pct: u32) -> Self {
        Self { grace_period, _drift_pct: drift_pct }
    }
}

#[async_trait]
impl Reconciler for AnthropicReconciler {
    fn name(&self) -> &'static str {
        "anthropic"
    }

    async fn reconcile_window(
        &self,
        pool: &AuditPool,
        since: DateTime<Utc>,
    ) -> Result<ReconcileOutcome, sqlx::Error> {
        let cutoff = Utc::now()
            - chrono::Duration::from_std(self.grace_period)
                .unwrap_or_else(|_| chrono::Duration::seconds(300));

        let rows: Vec<(String,)> = sqlx::query_as(
            r#"SELECT request_id FROM spend_events
                WHERE provider = 'anthropic'
                  AND actual_cost_cents IS NULL
                  AND ts >= ?
                  AND ts < ?"#,
        )
        .bind(since.to_rfc3339())
        .bind(cutoff.to_rfc3339())
        .fetch_all(pool)
        .await?;

        let mut outcome = ReconcileOutcome::default();
        for (rid,) in rows {
            warn!(
                provider = "anthropic",
                request_id = %rid,
                "spend row past grace period with null actual_cost_cents — usage stream likely truncated"
            );
            outcome.drift_alerts += 1;
        }
        Ok(outcome)
    }
}
