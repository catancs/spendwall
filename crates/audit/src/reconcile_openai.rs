//! OpenAIReconciler — hour-aggregate drift check for `provider = 'openai'`.
//!
//! OpenAI's per-request usage isn't queryable in real-time, but the
//! `/v1/usage` endpoint returns hour-bucketed cost aggregates. We sum the
//! daemon's `actual_cost_cents` (or `estimated_cost_cents` if actual is
//! still NULL — best-effort) for the look-back window and compare against
//! the upstream total. If they drift by more than `drift_pct` we surface
//! a single drift alert.
//!
//! This is a "did we get the math approximately right?" sanity check, not
//! a per-row backfill: there's no way to map an hour-aggregate cost back
//! to individual `request_id`s. So `rows_updated` is always 0.

use crate::reconcile::{ReconcileOutcome, Reconciler};
use crate::AuditPool;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::time::Duration;
use tracing::{debug, warn};

#[derive(Debug, Deserialize)]
struct UsageResponse {
    #[serde(default)]
    data: Vec<UsageBucket>,
}

#[derive(Debug, Deserialize)]
struct UsageBucket {
    #[serde(default)]
    aggregation_timestamp: Option<i64>,
    /// Mocked field name we control end-to-end. The real OpenAI `/v1/usage`
    /// payload has more fields and a different schema; this struct is the
    /// minimum we depend on for drift comparison.
    #[serde(default)]
    total_cost_cents_estimate: Option<i64>,
}

pub struct OpenAIReconciler {
    usage_base: String,
    api_key: String,
    drift_pct: u32,
}

impl OpenAIReconciler {
    pub fn new(usage_base: String, api_key: String, drift_pct: u32) -> Self {
        Self { usage_base, api_key, drift_pct }
    }
}

#[async_trait]
impl Reconciler for OpenAIReconciler {
    fn name(&self) -> &'static str {
        "openai"
    }

    async fn reconcile_window(
        &self,
        pool: &AuditPool,
        since: DateTime<Utc>,
    ) -> Result<ReconcileOutcome, sqlx::Error> {
        // Daemon-side aggregate: prefer actual_cost_cents, fall back to
        // estimated when null. If we have no rows at all, nothing to check.
        let daemon_total: i64 = sqlx::query_scalar(
            r#"SELECT COALESCE(SUM(COALESCE(actual_cost_cents, estimated_cost_cents)), 0)
                FROM spend_events
                WHERE provider = 'openai' AND ts >= ?"#,
        )
        .bind(since.to_rfc3339())
        .fetch_one(pool)
        .await?;

        if daemon_total == 0 {
            return Ok(ReconcileOutcome::default());
        }

        // Per-tick client build is acceptable here — the loop ticks every
        // 30s by default, not per request. Hoisting into a struct field
        // would just cost a `Mutex<Client>` for no measurable win.
        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
        {
            Ok(c) => c,
            Err(e) => {
                warn!(error = %e, "openai reconcile: reqwest build failed");
                return Ok(ReconcileOutcome::default());
            }
        };

        let url = format!("{}/v1/usage", self.usage_base.trim_end_matches('/'));
        let resp = match client
            .get(&url)
            .bearer_auth(&self.api_key)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                warn!(error = %e, "openai reconcile: GET /v1/usage failed");
                return Ok(ReconcileOutcome::default());
            }
        };

        if !resp.status().is_success() {
            let status = resp.status();
            warn!(status = %status, "openai reconcile: non-2xx from upstream");
            if matches!(status.as_u16(), 401 | 403 | 404) {
                // Configuration-class failure — propagate so the loop's "reconcile failed"
                // warn fires once per tick (not just per-occurrence). A misconfigured key
                // would otherwise report "no drift" forever.
                return Err(sqlx::Error::Protocol(format!("openai usage api: HTTP {}", status)));
            }
            return Ok(ReconcileOutcome::default());
        }

        let body: UsageResponse = match resp.json().await {
            Ok(b) => b,
            Err(e) => {
                warn!(error = %e, "openai reconcile: JSON parse failed");
                return Ok(ReconcileOutcome::default());
            }
        };

        let upstream_total: i64 = body
            .data
            .iter()
            .filter_map(|b| b.total_cost_cents_estimate)
            .sum();

        debug!(
            daemon_total,
            upstream_total,
            buckets = body.data.len(),
            "openai reconcile: tallies"
        );

        if upstream_total == 0 {
            // Upstream has nothing to compare against (e.g. test acct, or
            // window predates any traffic). Don't false-alarm.
            return Ok(ReconcileOutcome::default());
        }

        let mut outcome = ReconcileOutcome::default();
        if crate::reconcile::drift_exceeds(upstream_total, daemon_total, self.drift_pct) {
            warn!(
                daemon_total,
                upstream_total,
                drift_pct = self.drift_pct,
                "openai reconcile: aggregate drift exceeded threshold"
            );
            outcome.drift_alerts += 1;
        }

        let _ = body
            .data
            .first()
            .and_then(|b| b.aggregation_timestamp); // touch to keep field used.
        Ok(outcome)
    }
}
