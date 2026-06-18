use crate::AuditPool;
use chrono::{DateTime, Utc};
use serde::Serialize;

#[derive(Clone)]
pub struct AuditQuery {
    pool: AuditPool,
}

#[derive(Debug, Serialize)]
pub struct PerAgentRow {
    pub agent_id: String,
    pub cost_cents: i64,
}

/// One bucket of `spendwall ls --by app`: human label + summed actual cost.
/// Anonymous rows (NULL `peer_app`, e.g. proxy or webhook traffic) are
/// rolled up into a single bucket labelled `"(anonymous)"` so the total
/// reconciles against `period_total`.
#[derive(Debug, Serialize)]
pub struct PerAppRow {
    pub app: String,
    pub cost_cents: i64,
}

/// One hourly bucket of the spend-over-time chart: RFC3339 hour start (UTC,
/// `…THH:00:00Z`) + summed actual cost of successful spends in that hour.
#[derive(Debug, Serialize)]
pub struct SeriesPoint {
    pub bucket: String,
    pub cost_cents: i64,
}

impl AuditQuery {
    pub fn new(pool: AuditPool) -> Self {
        Self { pool }
    }

    /// Borrow the underlying SQLite pool. Used by Phase-4 approval helpers
    /// (panel routes, expirer, proxy hold-and-poll) that share the audit DB
    /// without owning a copy of the pool handle.
    pub fn pool(&self) -> &AuditPool {
        &self.pool
    }

    pub async fn period_total(&self, since: DateTime<Utc>) -> Result<i64, sqlx::Error> {
        let v: Option<i64> = sqlx::query_scalar(
            "SELECT COALESCE(SUM(actual_cost_cents),0) FROM spend_events
             WHERE ts >= ? AND outcome = 'success'",
        )
        .bind(since.to_rfc3339())
        .fetch_one(&self.pool)
        .await?;
        Ok(v.unwrap_or(0))
    }

    pub async fn per_agent(&self, since: DateTime<Utc>, limit: i64) -> Result<Vec<PerAgentRow>, sqlx::Error> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT agent_id, COALESCE(SUM(actual_cost_cents),0) AS c FROM spend_events
             WHERE ts >= ? AND outcome = 'success'
             GROUP BY agent_id ORDER BY c DESC LIMIT ?",
        )
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(a, c)| PerAgentRow { agent_id: a, cost_cents: c }).collect())
    }

    /// Group successful spend by resolved `peer_app` label. Rows with NULL
    /// `peer_app` (anonymous: capture failed or arrived via non-UDS path)
    /// are rolled into a single `"(anonymous)"` bucket; that bucket is
    /// always the catch-all so the per-app slice sums to `period_total`.
    pub async fn per_app(&self, since: DateTime<Utc>, limit: i64) -> Result<Vec<PerAppRow>, sqlx::Error> {
        let rows: Vec<(Option<String>, i64)> = sqlx::query_as(
            "SELECT peer_app, COALESCE(SUM(actual_cost_cents),0) AS c FROM spend_events
             WHERE ts >= ? AND outcome = 'success'
             GROUP BY peer_app ORDER BY c DESC LIMIT ?",
        )
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(label, c)| PerAppRow {
                app: label.unwrap_or_else(|| "(anonymous)".to_string()),
                cost_cents: c,
            })
            .collect())
    }

    /// Successful spend grouped into hourly buckets since `since`, ascending.
    /// Buckets with no spend are simply absent (the UI renders gaps as zero).
    pub async fn period_series(&self, since: DateTime<Utc>) -> Result<Vec<SeriesPoint>, sqlx::Error> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT strftime('%Y-%m-%dT%H:00:00Z', ts) AS bucket,
                    COALESCE(SUM(actual_cost_cents),0) AS c
             FROM spend_events
             WHERE ts >= ? AND outcome = 'success'
             GROUP BY bucket ORDER BY bucket ASC",
        )
        .bind(since.to_rfc3339())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(bucket, c)| SeriesPoint { bucket, cost_cents: c }).collect())
    }
}

/// One row from `anomaly_detections`, newest first.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct DetectionRow {
    pub id: String,
    pub ts: String,
    pub agent_id: String,
    pub kind: String,
    pub severity: String,
    pub observed_cents: i64,
    pub baseline_mean_cents: i64,
    pub z_score: f64,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct EventRow {
    pub id: String,
    pub ts: String,
    pub agent_id: String,
    pub provider: String,
    pub decision: String,
    pub estimated_cost_cents: i64,
    pub actual_cost_cents: Option<i64>,
    pub outcome: String,
}

// Decoder shape for `SELECT id, ts, agent_id, provider, decision,
// estimated_cost_cents, actual_cost_cents, outcome ...` — used twice
// (recent_non_allowed, tag_filter). Aliased to satisfy clippy's
// `type_complexity` lint and to give the column projection a name.
type EventRowTuple = (String, String, String, String, String, i64, Option<i64>, String);

/// Column projection shared by every event query (`recent_non_allowed`,
/// `tag_filter`, `events_filtered`).
const EVENT_COLS: &str =
    "id, ts, agent_id, provider, decision, estimated_cost_cents, actual_cost_cents, outcome";

fn event_from_tuple(t: EventRowTuple) -> EventRow {
    let (id, ts, agent_id, provider, decision, estimated_cost_cents, actual_cost_cents, outcome) = t;
    EventRow { id, ts, agent_id, provider, decision, estimated_cost_cents, actual_cost_cents, outcome }
}

impl AuditQuery {
    pub async fn recent_non_allowed(
        &self,
        since: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<EventRow>, sqlx::Error> {
        let rows: Vec<EventRowTuple> = sqlx::query_as(&format!(
            "SELECT {EVENT_COLS} FROM spend_events WHERE decision != 'allowed' AND ts >= ?
             ORDER BY ts DESC LIMIT ?",
        ))
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(event_from_tuple).collect())
    }

    /// Per-request events matching any combination of agent / app / tag, within
    /// the time window, newest first. Filters that are `None` are not applied —
    /// no filter means "all events since". Powers the panel's usage drill-down.
    pub async fn events_filtered(
        &self,
        since: DateTime<Utc>,
        agent: Option<&str>,
        app: Option<&str>,
        tag_key: Option<&str>,
        tag_value: Option<&str>,
        limit: i64,
    ) -> Result<Vec<EventRow>, sqlx::Error> {
        let mut sql = format!("SELECT {EVENT_COLS} FROM spend_events WHERE ts >= ?");
        if agent.is_some() {
            sql.push_str(" AND agent_id = ?");
        }
        if app.is_some() {
            sql.push_str(" AND peer_app = ?");
        }
        let tag = tag_key.zip(tag_value);
        if tag.is_some() {
            sql.push_str(" AND json_extract(tags, ?) = ?");
        }
        sql.push_str(" ORDER BY ts DESC LIMIT ?");

        let mut q = sqlx::query_as::<_, EventRowTuple>(&sql).bind(since.to_rfc3339());
        if let Some(a) = agent {
            q = q.bind(a.to_string());
        }
        if let Some(a) = app {
            q = q.bind(a.to_string());
        }
        if let Some((k, v)) = tag {
            q = q.bind(format!("$.{k}")).bind(v.to_string());
        }
        let rows = q.bind(limit).fetch_all(&self.pool).await?;
        Ok(rows.into_iter().map(event_from_tuple).collect())
    }

    /// Recent anomaly detections, newest first. Read-only feed for the panel
    /// `/api/anomalies` route; `request_id`/`window_start` are intentionally
    /// omitted since the UI list only renders the summary columns.
    pub async fn list_recent_detections(&self, limit: i64) -> Result<Vec<DetectionRow>, sqlx::Error> {
        sqlx::query_as::<_, DetectionRow>(
            "SELECT id, ts, agent_id, kind, severity, observed_cents,
                    baseline_mean_cents, z_score, message
             FROM anomaly_detections ORDER BY ts DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn tag_filter(
        &self,
        key: &str,
        value: &str,
        since: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<EventRow>, sqlx::Error> {
        let path = format!("$.{key}");
        let rows: Vec<EventRowTuple> = sqlx::query_as(&format!(
            "SELECT {EVENT_COLS} FROM spend_events WHERE json_extract(tags, ?) = ? AND ts >= ?
             ORDER BY ts DESC LIMIT ?",
        ))
        .bind(&path)
        .bind(value)
        .bind(since.to_rfc3339())
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(event_from_tuple).collect())
    }
}
