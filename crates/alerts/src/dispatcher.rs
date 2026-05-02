//! `AlertDispatcher` — fan an `Alert` to all configured transports with
//! retry-with-exponential-backoff. After `max_attempts`, the failure is
//! persisted to the `alert_deadletter` table so a human can triage.
//!
//! `backoff_delay` is exposed as a free function so the math is unit-
//! testable independently of the async retry loop.

use crate::alert::Alert;
use crate::transport::{Transport, TransportError};
use spendwall_audit::AuditPool;
use std::sync::Arc;
use std::time::Duration;
use tracing::warn;

#[derive(Clone, Debug)]
pub struct DispatcherConfig {
    pub max_attempts: u32,
    pub base: Duration,
    pub max: Duration,
}

impl Default for DispatcherConfig {
    fn default() -> Self {
        Self { max_attempts: 5, base: Duration::from_millis(500), max: Duration::from_secs(30) }
    }
}

/// Capped exponential backoff: `base * 2^attempt`, clamped to `cfg.max`.
///
/// The shift is bounded at `attempt.min(20)` so a runaway counter never
/// overflows the `u32` shift; very large attempts simply hit `cfg.max`.
pub fn backoff_delay(attempt: u32, cfg: &DispatcherConfig) -> Duration {
    let scaled = cfg.base.saturating_mul(1u32 << attempt.min(20));
    if scaled > cfg.max {
        cfg.max
    } else {
        scaled
    }
}

pub struct AlertDispatcher {
    transports: Vec<Arc<dyn Transport>>,
    pool: AuditPool,
    cfg: DispatcherConfig,
}

impl AlertDispatcher {
    pub fn new(transports: Vec<Arc<dyn Transport>>, pool: AuditPool, cfg: DispatcherConfig) -> Self {
        Self { transports, pool, cfg }
    }

    /// Deliver an alert across all transports. Each transport retries
    /// independently; failures after `max_attempts` land in the DLQ.
    pub async fn dispatch(&self, alert: &Alert) {
        for t in &self.transports {
            self.deliver_with_retry(t.as_ref(), alert).await;
        }
    }

    async fn deliver_with_retry(&self, t: &dyn Transport, alert: &Alert) {
        let mut last_err: Option<String> = None;
        let mut attempts_taken: u32 = 0;
        for attempt in 0..self.cfg.max_attempts {
            attempts_taken = attempt + 1;
            match t.deliver(alert).await {
                Ok(()) => return,
                Err(TransportError::Permanent(e)) => {
                    last_err = Some(format!("permanent: {e}"));
                    break;
                }
                Err(TransportError::Retryable(e)) => {
                    last_err = Some(format!("retryable: {e}"));
                    if attempt + 1 < self.cfg.max_attempts {
                        tokio::time::sleep(backoff_delay(attempt, &self.cfg)).await;
                    }
                }
            }
        }
        let err = last_err.unwrap_or_else(|| "unknown".into());
        warn!(
            transport = t.name(),
            attempts = attempts_taken,
            error = %err,
            "alert delivery failed; landing in DLQ"
        );
        if let Err(e) = sqlx::query(
            r#"INSERT INTO alert_deadletter (ts, alert_kind, severity, transport, attempts, payload_json, last_error)
               VALUES (?, ?, ?, ?, ?, ?, ?)"#,
        )
        .bind(alert.ts.to_rfc3339())
        .bind(serde_json::to_string(&alert.kind).unwrap_or_default())
        .bind(serde_json::to_string(&alert.severity).unwrap_or_default())
        .bind(t.name())
        .bind(attempts_taken as i64)
        .bind(serde_json::to_string(&alert.payload).unwrap_or_default())
        .bind(err)
        .execute(&self.pool)
        .await
        {
            warn!(
                transport = t.name(),
                error = %e,
                "failed to persist alert_deadletter row — alert lost"
            );
        }
    }
}
