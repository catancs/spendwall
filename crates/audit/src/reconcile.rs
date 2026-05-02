//! Reconciliation primitives for Plan-3 Phase-6.
//!
//! A `Reconciler` is a per-provider strategy that runs every
//! `cfg.reconciliation.interval_secs` and tries to backfill the
//! `actual_cost_cents` column on `spend_events` rows the daemon estimated
//! at request time. When `actual_cost_cents` deviates from
//! `estimated_cost_cents` by more than the configured drift percent the
//! reconciler counts a drift alert (delivery is owned elsewhere; here we
//! just surface a tally per tick).
//!
//! Plan-1 shipped a tiny `update_actual_cost(pool, request_id, cents)`
//! helper. It remains as the canonical write path (idempotent UPDATE) and
//! is reused by `FakeReconciler` and by any future provider integration
//! that maps a usage record back to a single daemon row.

use crate::AuditPool;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// Result of a single reconciliation pass over the look-back window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileOutcome {
    /// Number of `spend_events` rows whose `actual_cost_cents` was filled
    /// or corrected by this pass.
    pub rows_updated: u64,
    /// Number of rows whose actual-vs-estimated drift exceeded the
    /// configured percent threshold.
    pub drift_alerts: u64,
}

impl ReconcileOutcome {
    pub fn merge(self, other: ReconcileOutcome) -> Self {
        Self {
            rows_updated: self.rows_updated + other.rows_updated,
            drift_alerts: self.drift_alerts + other.drift_alerts,
        }
    }
}

/// Single per-request usage record returned by a provider lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRecord {
    pub request_id: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub actual_cost_cents: i64,
}

/// A reconciler maps daemon rows missing `actual_cost_cents` (within a
/// look-back window) to provider-side truth, updating the row and tallying
/// drift alerts. Implementations are expected to be best-effort: errors
/// are logged and absorbed by the loop, never panicked.
#[async_trait]
pub trait Reconciler {
    /// Provider identifier ("anthropic", "openai", ...). Used for logs.
    fn name(&self) -> &'static str;

    /// Run a single reconciliation pass: scan rows whose `ts >= since` and
    /// take whatever provider-specific action applies.
    async fn reconcile_window(
        &self,
        pool: &AuditPool,
        since: DateTime<Utc>,
    ) -> Result<ReconcileOutcome, sqlx::Error>;
}

/// Idempotent `UPDATE` of a single row's `actual_cost_cents`. Plan-1
/// shipped this as the public reconciliation surface; Plan-3 keeps it for
/// backwards compatibility and as the canonical write path inside
/// `FakeReconciler` and other per-request reconcilers.
pub async fn update_actual_cost(
    pool: &AuditPool,
    request_id: &str,
    cents: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE spend_events SET actual_cost_cents = ? WHERE request_id = ?")
        .bind(cents)
        .bind(request_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Test-only reconciler that consumes a pre-canned list of usage records
/// the first time `reconcile_window` is called. Subsequent calls do
/// nothing.
pub struct FakeReconciler {
    records: Mutex<Vec<UsageRecord>>,
    drift_pct: u32,
}

impl FakeReconciler {
    pub fn with_records(records: Vec<UsageRecord>) -> Self {
        Self::with_records_and_drift(records, 15)
    }

    pub fn with_records_and_drift(records: Vec<UsageRecord>, drift_pct: u32) -> Self {
        Self { records: Mutex::new(records), drift_pct }
    }
}

#[async_trait]
impl Reconciler for FakeReconciler {
    fn name(&self) -> &'static str {
        "fake"
    }

    async fn reconcile_window(
        &self,
        pool: &AuditPool,
        _since: DateTime<Utc>,
    ) -> Result<ReconcileOutcome, sqlx::Error> {
        let records: Vec<UsageRecord> = {
            let mut guard = self.records.lock().await;
            std::mem::take(&mut *guard)
        };
        let mut outcome = ReconcileOutcome::default();
        for r in records {
            // Pull the original estimate so we can compute drift.
            let estimated: Option<i64> = sqlx::query_scalar(
                "SELECT estimated_cost_cents FROM spend_events WHERE request_id = ?",
            )
            .bind(&r.request_id)
            .fetch_optional(pool)
            .await?;
            let Some(estimated) = estimated else { continue };

            update_actual_cost(pool, &r.request_id, r.actual_cost_cents).await?;
            outcome.rows_updated += 1;

            if drift_exceeds(estimated, r.actual_cost_cents, self.drift_pct) {
                outcome.drift_alerts += 1;
            }
        }
        Ok(outcome)
    }
}

/// Returns true when `|actual - estimated| / max(estimated, 1) * 100 >=
/// drift_pct`. Estimates of 0 are treated as drift-detected when actual is
/// non-zero (any positive cost where we expected zero is meaningful).
pub(crate) fn drift_exceeds(estimated: i64, actual: i64, drift_pct: u32) -> bool {
    if estimated == 0 {
        return actual > 0;
    }
    let diff = (actual - estimated).unsigned_abs();
    // drift_pct is i64 to keep arithmetic in one type
    let threshold = (estimated.unsigned_abs() * drift_pct as u64).div_ceil(100);
    diff >= threshold
}

/// Background scheduler. Wakes every `interval`, runs each reconciler over
/// a look-back window of `2 * interval`, and exits promptly on cancel.
///
/// `drift_pct` is forwarded to per-call helpers that need it; the loop
/// itself doesn't interpret it.
pub async fn reconcile_loop(
    pool: AuditPool,
    providers: Vec<Arc<dyn Reconciler + Send + Sync>>,
    interval: Duration,
    drift_pct: u32,
    cancel: CancellationToken,
) {
    let _ = drift_pct; // currently informational; reconcilers carry their own threshold.
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(interval) => {
                // Look back 2x the tick to give per-request lookups time to
                // settle while keeping pass cost bounded.
                let since = Utc::now() - chrono::Duration::from_std(interval * 2)
                    .unwrap_or_else(|_| chrono::Duration::seconds(60));
                for p in providers.iter() {
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        res = p.reconcile_window(&pool, since) => {
                            match res {
                                Ok(o) if o.rows_updated > 0 || o.drift_alerts > 0 => {
                                    info!(
                                        provider = p.name(),
                                        rows_updated = o.rows_updated,
                                        drift_alerts = o.drift_alerts,
                                        "reconcile pass completed"
                                    );
                                }
                                Ok(_) => {}
                                Err(e) => warn!(provider = p.name(), error = %e, "reconcile failed"),
                            }
                        }
                    }
                }
            }
        }
    }
}
