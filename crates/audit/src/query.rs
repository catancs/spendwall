use crate::AuditPool;
use chrono::{DateTime, Utc};
use serde::Serialize;

#[derive(Clone)]
pub struct AuditQuery { pool: AuditPool }

#[derive(Debug, Serialize)]
pub struct PerAgentRow { pub agent_id: String, pub cost_cents: i64 }

impl AuditQuery {
    pub fn new(pool: AuditPool) -> Self { Self { pool } }

    pub async fn period_total(&self, since: DateTime<Utc>) -> Result<i64, sqlx::Error> {
        let v: Option<i64> = sqlx::query_scalar(
            "SELECT COALESCE(SUM(actual_cost_cents),0) FROM spend_events
             WHERE ts >= ? AND outcome = 'success'")
            .bind(since.to_rfc3339()).fetch_one(&self.pool).await?;
        Ok(v.unwrap_or(0))
    }

    pub async fn per_agent(&self, since: DateTime<Utc>, limit: i64) -> Result<Vec<PerAgentRow>, sqlx::Error> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT agent_id, COALESCE(SUM(actual_cost_cents),0) AS c FROM spend_events
             WHERE ts >= ? AND outcome = 'success'
             GROUP BY agent_id ORDER BY c DESC LIMIT ?")
            .bind(since.to_rfc3339()).bind(limit).fetch_all(&self.pool).await?;
        Ok(rows.into_iter().map(|(a, c)| PerAgentRow { agent_id: a, cost_cents: c }).collect())
    }
}
