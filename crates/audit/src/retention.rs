//! Retention pruning for the audit DB.
//!
//! `config.retention.spend_events_keep_days` caps how long per-request audit
//! history is kept, but nothing deletes old rows — so the `spend_events` table
//! (and the append-only `anomaly_detections` log) grow unbounded. This module
//! provides the DELETE the orchestrator ticks periodically (daily) from
//! `bin/spendwall-daemon/src/wire.rs`.
//!
//! Both tables store `ts` as RFC3339 text (UTC, `…Z`), exactly as the writer
//! binds it (`SpendEvent::ts.to_rfc3339()`) and as every query filters it
//! (`since.to_rfc3339()`). RFC3339 UTC timestamps sort lexicographically, so a
//! plain `ts < ?` string comparison against the RFC3339 cutoff is correct and
//! uses the existing `idx_*_ts` indexes.

use crate::AuditPool;
use chrono::{Duration, Utc};

/// Delete `spend_events` rows older than `now - keep_days`, returning the
/// number of rows deleted.
///
/// `keep_days <= 0` means "retain forever": a no-op that returns 0 without
/// touching the table. The cutoff is computed in the same RFC3339-text domain
/// the `ts` column uses, so the comparison is correct and index-backed.
pub async fn prune_spend_events(pool: &AuditPool, keep_days: i64) -> Result<u64, sqlx::Error> {
    if keep_days <= 0 {
        return Ok(0);
    }
    let cutoff = (Utc::now() - Duration::days(keep_days)).to_rfc3339();
    let n = sqlx::query("DELETE FROM spend_events WHERE ts < ?")
        .bind(cutoff)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n)
}

/// Delete `anomaly_detections` rows older than `now - keep_days`, returning the
/// number of rows deleted. Mirrors `prune_spend_events`: the detections log is
/// append-only with an RFC3339 `ts` column and an `idx_anomaly_detections_ts`
/// index, so it grows unbounded on the same axis and prunes identically.
///
/// `keep_days <= 0` is a no-op that returns 0.
pub async fn prune_anomaly_detections(pool: &AuditPool, keep_days: i64) -> Result<u64, sqlx::Error> {
    if keep_days <= 0 {
        return Ok(0);
    }
    let cutoff = (Utc::now() - Duration::days(keep_days)).to_rfc3339();
    let n = sqlx::query("DELETE FROM anomaly_detections WHERE ts < ?")
        .bind(cutoff)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrations::run_migrations;
    use crate::open_pool;
    use tempfile::tempdir;

    /// Insert a `spend_events` row with an explicit RFC3339 `ts`. Only the
    /// columns the prune query touches need real values; the rest get minimal
    /// NOT-NULL-satisfying defaults.
    async fn insert_event(pool: &AuditPool, id: &str, ts: &str) {
        sqlx::query(
            "INSERT INTO spend_events
                (id, ts, agent_id, provider, source, estimated_cost_cents, decision, outcome)
             VALUES (?, ?, 'a1', 'openai', 'proxy', 10, 'allowed', 'success')",
        )
        .bind(id)
        .bind(ts)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn insert_detection(pool: &AuditPool, id: &str, ts: &str) {
        sqlx::query(
            "INSERT INTO anomaly_detections
                (id, ts, agent_id, kind, severity, observed_cents,
                 baseline_mean_cents, z_score, message)
             VALUES (?, ?, 'a1', 'event_cost', 'warning', 500, 100, 4.2, 'spike')",
        )
        .bind(id)
        .bind(ts)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn count(pool: &AuditPool, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}")).fetch_one(pool).await.unwrap()
    }

    #[tokio::test]
    async fn prunes_old_spend_events_keeps_recent() {
        let dir = tempdir().unwrap();
        let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
        run_migrations(&pool).await.unwrap();

        // keep_days = 30: an event 400 days old is past the cutoff, one 5 days
        // old (and one "now") are within it.
        let old = (Utc::now() - Duration::days(400)).to_rfc3339();
        let recent = (Utc::now() - Duration::days(5)).to_rfc3339();
        let now = Utc::now().to_rfc3339();
        insert_event(&pool, "old", &old).await;
        insert_event(&pool, "recent", &recent).await;
        insert_event(&pool, "now", &now).await;
        assert_eq!(count(&pool, "spend_events").await, 3);

        let deleted = prune_spend_events(&pool, 30).await.unwrap();
        assert_eq!(deleted, 1, "exactly the 400-day-old row is removed");
        assert_eq!(count(&pool, "spend_events").await, 2);

        // The surviving rows are the recent ones; the old id is gone.
        let old_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM spend_events WHERE id = 'old'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(old_left, 0, "old row deleted");
        let recent_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM spend_events WHERE id = 'recent'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(recent_left, 1, "recent row kept");
    }

    #[tokio::test]
    async fn keep_days_zero_or_negative_is_noop() {
        let dir = tempdir().unwrap();
        let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
        run_migrations(&pool).await.unwrap();

        let old = (Utc::now() - Duration::days(9999)).to_rfc3339();
        insert_event(&pool, "ancient", &old).await;

        // 0 == retain forever.
        assert_eq!(prune_spend_events(&pool, 0).await.unwrap(), 0);
        // Negative is also retain-forever, never an underflow / delete-all.
        assert_eq!(prune_spend_events(&pool, -1).await.unwrap(), 0);
        assert_eq!(count(&pool, "spend_events").await, 1, "no-op leaves the ancient row");
    }

    #[tokio::test]
    async fn prunes_old_anomaly_detections_keeps_recent() {
        let dir = tempdir().unwrap();
        let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
        run_migrations(&pool).await.unwrap();

        let old = (Utc::now() - Duration::days(400)).to_rfc3339();
        let recent = (Utc::now() - Duration::days(5)).to_rfc3339();
        insert_detection(&pool, "old", &old).await;
        insert_detection(&pool, "recent", &recent).await;

        let deleted = prune_anomaly_detections(&pool, 30).await.unwrap();
        assert_eq!(deleted, 1);
        assert_eq!(count(&pool, "anomaly_detections").await, 1);

        // keep_days <= 0 is a no-op here too.
        assert_eq!(prune_anomaly_detections(&pool, 0).await.unwrap(), 0);
        assert_eq!(count(&pool, "anomaly_detections").await, 1);
    }
}
