//! Approvals table helpers (Plan-2 Phase 4).
//!
//! Wraps the `approvals` table created in the Plan-1 initial migration.
//! Functions used by:
//!   - `panel::approvals` HTTP routes (list / resolve)
//!   - `approvals::create_and_wait` (insert pending + poll status; the shared
//!     hold engine used by both the proxy and the sdk_api pre-approval route)
//!   - `daemon::expirer` (background sweep of stale rows)

use anyhow::Result;
use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

/// In-memory shape of a row in the `approvals` table.
///
/// `created_at` and `expires_at` are stored as RFC3339 strings in SQLite and
/// parsed back to `DateTime<Utc>` on read.
#[derive(Debug, Clone)]
pub struct ApprovalRow {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub agent_id: String,
    pub requested_action: String,
    pub estimated_cost_cents: i64,
    pub justification: Option<String>,
    pub scope_predicate_json: String,
    pub ttl_seconds: i64,
    pub expires_at: DateTime<Utc>,
}

/// Resolution action recorded by the panel UI when a human grants or denies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveAction {
    Granted,
    Denied,
}

impl ResolveAction {
    fn as_status(self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::Denied => "denied",
        }
    }
}

/// Insert a pending approval row. Status is hard-coded `'pending'`.
pub async fn insert_pending(pool: &SqlitePool, row: &ApprovalRow) -> Result<()> {
    sqlx::query(
        r#"INSERT INTO approvals
           (id, created_at, expires_at, agent_id, requested_action, estimated_cost_cents,
            justification, scope_predicate, ttl_seconds, status)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending')"#,
    )
    .bind(&row.id)
    .bind(row.created_at.to_rfc3339())
    .bind(row.expires_at.to_rfc3339())
    .bind(&row.agent_id)
    .bind(&row.requested_action)
    .bind(row.estimated_cost_cents)
    .bind(&row.justification)
    .bind(&row.scope_predicate_json)
    .bind(row.ttl_seconds)
    .execute(pool)
    .await?;
    Ok(())
}

// Decoder shape for the `list_pending` projection.
//
// Columns: id, created_at, expires_at, agent_id, requested_action,
// estimated_cost_cents, justification, scope_predicate, ttl_seconds.
type PendingRowTuple = (String, String, String, String, String, i64, Option<String>, String, i64);

/// List all rows where `status = 'pending'`, oldest first.
pub async fn list_pending(pool: &SqlitePool) -> Result<Vec<ApprovalRow>> {
    let rows: Vec<PendingRowTuple> = sqlx::query_as(
        r#"SELECT id, created_at, expires_at, agent_id, requested_action, estimated_cost_cents,
                  justification, scope_predicate, ttl_seconds
           FROM approvals WHERE status = 'pending' ORDER BY created_at ASC"#,
    )
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(ApprovalRow {
            id: r.0,
            created_at: parse_rfc3339(&r.1)?,
            expires_at: parse_rfc3339(&r.2)?,
            agent_id: r.3,
            requested_action: r.4,
            estimated_cost_cents: r.5,
            justification: r.6,
            scope_predicate_json: r.7,
            ttl_seconds: r.8,
        });
    }
    Ok(out)
}

/// Transition `pending → granted|denied`. No-op if the row is not pending.
pub async fn mark_resolved(pool: &SqlitePool, id: &str, action: ResolveAction) -> Result<()> {
    sqlx::query(
        r#"UPDATE approvals SET status = ?, resolved_at = ?
           WHERE id = ? AND status = 'pending'"#,
    )
    .bind(action.as_status())
    .bind(Utc::now().to_rfc3339())
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Mark every pending row whose `expires_at` is in the past as `'timeout'`.
/// Returns the number of rows updated.
pub async fn expire_stale(pool: &SqlitePool) -> Result<u64> {
    let now = Utc::now().to_rfc3339();
    let res = sqlx::query(
        r#"UPDATE approvals SET status = 'timeout', resolved_at = ?
           WHERE status = 'pending' AND expires_at < ?"#,
    )
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Read the current status for an approval id, if it exists.
pub async fn get_status(pool: &SqlitePool, id: &str) -> Result<Option<String>> {
    let row: Option<(String,)> =
        sqlx::query_as("SELECT status FROM approvals WHERE id = ?").bind(id).fetch_optional(pool).await?;
    Ok(row.map(|r| r.0))
}

fn parse_rfc3339(s: &str) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(s)?.with_timezone(&Utc))
}
