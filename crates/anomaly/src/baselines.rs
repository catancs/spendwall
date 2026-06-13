//! Persistence for anomaly baselines + the detections log (sqlx/SQLite).

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use crate::ewma::Baseline;
use crate::{AnomalyKind, Detection};

/// One row from `anomaly_baselines`.
#[derive(Debug, Clone, PartialEq)]
pub struct BaselineRow {
    pub agent_id: String,
    pub kind: String,
    pub bucket: String,
    pub baseline: Baseline,
}

/// Load every baseline row (called once at startup to seed the cache).
pub async fn load_all(pool: &SqlitePool) -> Result<Vec<BaselineRow>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (String, String, String, f64, f64, i64)>(
        "SELECT agent_id, kind, bucket, ewma_mean, ewma_var, sample_count FROM anomaly_baselines",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(agent_id, kind, bucket, mean, var, count)| BaselineRow {
            agent_id,
            kind,
            bucket,
            baseline: Baseline { mean, var, count: count.max(0) as u64 },
        })
        .collect())
}

/// Upsert one baseline.
pub async fn upsert(
    pool: &SqlitePool,
    agent_id: &str,
    kind: AnomalyKind,
    bucket: &str,
    b: &Baseline,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO anomaly_baselines
            (agent_id, kind, bucket, ewma_mean, ewma_var, sample_count, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(agent_id, kind, bucket) DO UPDATE SET
            ewma_mean = excluded.ewma_mean,
            ewma_var = excluded.ewma_var,
            sample_count = excluded.sample_count,
            updated_at = excluded.updated_at",
    )
    .bind(agent_id)
    .bind(kind.as_str())
    .bind(bucket)
    .bind(b.mean)
    .bind(b.var)
    .bind(b.count as i64)
    .bind(now.to_rfc3339())
    .execute(pool)
    .await?;
    Ok(())
}

fn severity_str(s: spendwall_alerts::Severity) -> &'static str {
    match s {
        spendwall_alerts::Severity::Info => "info",
        spendwall_alerts::Severity::Warning => "warning",
        spendwall_alerts::Severity::Critical => "critical",
    }
}

/// Append a detection to the audit log.
#[allow(clippy::too_many_arguments)]
pub async fn insert_detection(
    pool: &SqlitePool,
    id: &str,
    now: DateTime<Utc>,
    agent_id: &str,
    det: &Detection,
    request_id: Option<&str>,
    window_start: Option<DateTime<Utc>>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO anomaly_detections
            (id, ts, agent_id, kind, severity, observed_cents, baseline_mean_cents,
             z_score, message, request_id, window_start)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(now.to_rfc3339())
    .bind(agent_id)
    .bind(det.kind.as_str())
    .bind(severity_str(det.severity))
    .bind(det.observed_cents)
    .bind(det.baseline_mean_cents)
    .bind(det.z_score)
    .bind(&det.message)
    .bind(request_id)
    .bind(window_start.map(|w| w.to_rfc3339()))
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Open a migrated, file-backed pool. The returned `TempDir` guard must be
    /// held for the lifetime of the test so the SQLite file outlives the body;
    /// it is cleaned up when the guard drops (matches the audit-crate idiom of
    /// keeping the `tempdir()` guard alive rather than leaking it).
    async fn pool() -> (SqlitePool, TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let pool = spendwall_audit::open_pool(&path).await.unwrap();
        spendwall_audit::run_migrations_helper(&pool).await.unwrap();
        (pool, dir)
    }

    #[tokio::test]
    async fn upsert_then_load_roundtrips() {
        let (pool, _dir) = pool().await;
        let b = Baseline { mean: 123.0, var: 4.0, count: 30 };
        upsert(&pool, "agent-a", AnomalyKind::EventCost, "", &b, Utc::now()).await.unwrap();
        let rows = load_all(&pool).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].agent_id, "agent-a");
        assert_eq!(rows[0].kind, "event_cost");
        assert_eq!(rows[0].baseline.mean, 123.0);
        assert_eq!(rows[0].baseline.count, 30);
    }

    #[tokio::test]
    async fn upsert_is_idempotent_on_key() {
        let (pool, _dir) = pool().await;
        let b1 = Baseline { mean: 1.0, var: 1.0, count: 1 };
        let b2 = Baseline { mean: 2.0, var: 2.0, count: 2 };
        upsert(&pool, "a", AnomalyKind::DailySpend, "3", &b1, Utc::now()).await.unwrap();
        upsert(&pool, "a", AnomalyKind::DailySpend, "3", &b2, Utc::now()).await.unwrap();
        let rows = load_all(&pool).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].baseline.mean, 2.0);
    }

    #[tokio::test]
    async fn insert_detection_persists() {
        let (pool, _dir) = pool().await;
        let det = Detection {
            kind: AnomalyKind::EventCost,
            severity: spendwall_alerts::Severity::Warning,
            observed_cents: 1000,
            baseline_mean_cents: 100,
            z_score: 5.2,
            message: "spike".into(),
        };
        insert_detection(&pool, "det-1", Utc::now(), "a", &det, Some("req-9"), None)
            .await
            .unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM anomaly_detections")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }
}
