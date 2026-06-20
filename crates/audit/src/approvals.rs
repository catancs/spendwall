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
    pub valid_for_seconds: i64,
    pub expires_at: DateTime<Utc>,
}

/// Resolution action recorded by the panel UI when a human grants or denies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveAction {
    Granted,
    Denied,
}

/// Insert a pending approval row. Status is hard-coded `'pending'`.
pub async fn insert_pending(pool: &SqlitePool, row: &ApprovalRow) -> Result<()> {
    sqlx::query(
        r#"INSERT INTO approvals
           (id, created_at, expires_at, agent_id, requested_action, estimated_cost_cents,
            justification, scope_predicate, ttl_seconds, valid_for_seconds, status)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending')"#,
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
    .bind(row.valid_for_seconds)
    .execute(pool)
    .await?;
    Ok(())
}

// Decoder shape for the `list_pending` projection.
//
// Columns: id, created_at, expires_at, agent_id, requested_action,
// estimated_cost_cents, justification, scope_predicate, ttl_seconds,
// valid_for_seconds.
type PendingRowTuple = (String, String, String, String, String, i64, Option<String>, String, i64, i64);

/// List all rows where `status = 'pending'`, oldest first.
pub async fn list_pending(pool: &SqlitePool) -> Result<Vec<ApprovalRow>> {
    let rows: Vec<PendingRowTuple> = sqlx::query_as(
        r#"SELECT id, created_at, expires_at, agent_id, requested_action, estimated_cost_cents,
                  justification, scope_predicate, ttl_seconds, valid_for_seconds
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
            valid_for_seconds: r.9,
        });
    }
    Ok(out)
}

/// Transition `pending → granted|denied`. No-op if the row is not pending.
///
/// On `Granted` the row becomes a consumable budget: `remaining_cents` is
/// armed to `estimated_cost_cents` and `expires_at` is RE-ARMED from "hold
/// deadline" to "consume-by deadline" (`now + valid_for_seconds`).
/// `resolver_user_id` records who clicked (None in open/no-users mode).
pub async fn mark_resolved(
    pool: &SqlitePool,
    id: &str,
    action: ResolveAction,
    resolver_user_id: Option<&str>,
) -> Result<()> {
    let now = Utc::now();
    match action {
        ResolveAction::Granted => {
            let pending: Option<(i64,)> =
                sqlx::query_as("SELECT valid_for_seconds FROM approvals WHERE id = ? AND status = 'pending'")
                    .bind(id)
                    .fetch_optional(pool)
                    .await?;
            let Some((valid_for,)) = pending else { return Ok(()) };
            let consume_by = now + chrono::Duration::seconds(valid_for);
            sqlx::query(
                r#"UPDATE approvals
                   SET status = 'granted', resolved_at = ?, resolver_user_id = ?,
                       remaining_cents = estimated_cost_cents, expires_at = ?
                   WHERE id = ? AND status = 'pending'"#,
            )
            .bind(now.to_rfc3339())
            .bind(resolver_user_id)
            .bind(consume_by.to_rfc3339())
            .bind(id)
            .execute(pool)
            .await?;
        }
        ResolveAction::Denied => {
            sqlx::query(
                r#"UPDATE approvals SET status = 'denied', resolved_at = ?, resolver_user_id = ?
                   WHERE id = ? AND status = 'pending'"#,
            )
            .bind(now.to_rfc3339())
            .bind(resolver_user_id)
            .bind(id)
            .execute(pool)
            .await?;
        }
    }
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

/// The agent id an approval is for, if the approval exists (Tier 2 §6.2): the
/// panel team-gates approval resolution by mapping this agent → team via
/// `agent_assignments`. Returns `None` for an unknown approval id.
pub async fn get_agent_id(pool: &SqlitePool, id: &str) -> Result<Option<String>> {
    let row: Option<(String,)> =
        sqlx::query_as("SELECT agent_id FROM approvals WHERE id = ?").bind(id).fetch_optional(pool).await?;
    Ok(row.map(|r| r.0))
}

fn parse_rfc3339(s: &str) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(s)?.with_timezone(&Utc))
}

/// A grant row as seen by the consumption engine and the panel grants list.
#[derive(Debug, Clone)]
pub struct GrantRow {
    pub id: String,
    pub agent_id: String,
    pub requested_action: String,
    pub scope_predicate_json: String,
    pub estimated_cost_cents: i64,
    /// NULL on pre-enforcement legacy rows — never consumable.
    pub remaining_cents: Option<i64>,
    pub expires_at: DateTime<Utc>,
    pub status: String,
}

// Columns: id, agent_id, requested_action, scope_predicate,
// estimated_cost_cents, remaining_cents, expires_at, status.
type GrantRowTuple = (String, String, String, String, i64, Option<i64>, String, String);

fn grant_from_tuple(r: GrantRowTuple) -> Result<GrantRow> {
    Ok(GrantRow {
        id: r.0,
        agent_id: r.1,
        requested_action: r.2,
        scope_predicate_json: r.3,
        estimated_cost_cents: r.4,
        remaining_cents: r.5,
        expires_at: parse_rfc3339(&r.6)?,
        status: r.7,
    })
}

const GRANT_COLS: &str = "id, agent_id, requested_action, scope_predicate, \
     estimated_cost_cents, remaining_cents, expires_at, status";

/// Live, armed grants for one agent, oldest first (FIFO drain order).
pub async fn list_consumable(pool: &SqlitePool, agent_id: &str) -> Result<Vec<GrantRow>> {
    let rows: Vec<GrantRowTuple> = sqlx::query_as(&format!(
        "SELECT {GRANT_COLS} FROM approvals
         WHERE status = 'granted' AND agent_id = ?
           AND remaining_cents IS NOT NULL AND expires_at > ?
         ORDER BY created_at ASC"
    ))
    .bind(agent_id)
    .bind(Utc::now().to_rfc3339())
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(grant_from_tuple).collect()
}

/// One row by id, any status (used by the inline self-consume).
pub async fn get_grant(pool: &SqlitePool, id: &str) -> Result<Option<GrantRow>> {
    let row: Option<GrantRowTuple> =
        sqlx::query_as(&format!("SELECT {GRANT_COLS} FROM approvals WHERE id = ?"))
            .bind(id)
            .fetch_optional(pool)
            .await?;
    row.map(grant_from_tuple).transpose()
}

/// Result of a successful CAS draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecrementResult {
    pub remaining_cents: i64,
    pub exhausted: bool,
}

/// Atomic budget draw. The WHERE clause is the arbiter under concurrency:
/// status, sufficient remaining, and non-expiry are all re-checked inside
/// the UPDATE, so a row expiring (or losing a race) between SELECT and
/// UPDATE can never be drawn. Returns None when the guard fails.
pub async fn cas_decrement(
    pool: &SqlitePool,
    id: &str,
    amount: i64,
    request_id: Option<&str>,
) -> Result<Option<DecrementResult>> {
    // Reject non-positive draws: a negative amount would pass `remaining_cents >= ?1`
    // and inflate the budget; a zero draw would pointlessly consume a zero-cent grant.
    if amount <= 0 {
        return Ok(None);
    }
    let now = Utc::now().to_rfc3339();
    let row: Option<(i64, String)> = sqlx::query_as(
        r#"UPDATE approvals
           SET remaining_cents = remaining_cents - ?1,
               status = CASE WHEN remaining_cents - ?1 <= 0 THEN 'consumed' ELSE 'granted' END,
               consumed_by_event_id = CASE WHEN remaining_cents - ?1 <= 0
                                           THEN ?2 ELSE consumed_by_event_id END
           WHERE id = ?3 AND status = 'granted'
             AND remaining_cents IS NOT NULL AND remaining_cents >= ?1
             AND expires_at > ?4
           RETURNING remaining_cents, status"#,
    )
    .bind(amount)
    .bind(request_id)
    .bind(id)
    .bind(&now)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(remaining, status)| DecrementResult {
        remaining_cents: remaining,
        exhausted: status == "consumed",
    }))
}

/// One row per budget draw — the consumption audit trail.
#[derive(Debug, Clone)]
pub struct ConsumptionRow {
    pub id: String,
    pub approval_id: String,
    /// spend_events.id (== request id). None at insert on the SDK check
    /// path; backfilled by `link_consumption_event` from observe.
    pub request_id: Option<String>,
    pub amount_cents: i64,
    pub consumed_at: DateTime<Utc>,
    pub source: String,
}

pub async fn insert_consumption(pool: &SqlitePool, row: &ConsumptionRow) -> Result<()> {
    sqlx::query(
        r#"INSERT INTO approval_consumptions
           (id, approval_id, request_id, amount_cents, consumed_at, source)
           VALUES (?, ?, ?, ?, ?, ?)"#,
    )
    .bind(&row.id)
    .bind(&row.approval_id)
    .bind(&row.request_id)
    .bind(row.amount_cents)
    .bind(row.consumed_at.to_rfc3339())
    .bind(&row.source)
    .execute(pool)
    .await?;
    Ok(())
}

/// Backfill the spend-event link for an SDK-path consumption. Only fills a
/// NULL link (first writer wins); returns rows affected (0 or 1).
pub async fn link_consumption_event(
    pool: &SqlitePool,
    consumption_id: &str,
    request_id: &str,
) -> Result<u64> {
    let res =
        sqlx::query("UPDATE approval_consumptions SET request_id = ? WHERE id = ? AND request_id IS NULL")
            .bind(request_id)
            .bind(consumption_id)
            .execute(pool)
            .await?;
    Ok(res.rows_affected())
}

/// Sweep granted rows past their consume-by deadline to 'expired'.
/// Only armed budgets (`remaining_cents IS NOT NULL`) can "expire unconsumed";
/// legacy unarmed rows are historical records and are left untouched.
/// Returns the number of rows updated.
pub async fn expire_granted(pool: &SqlitePool) -> Result<u64> {
    let now = Utc::now().to_rfc3339();
    let res = sqlx::query(
        r#"UPDATE approvals SET status = 'expired'
           WHERE status = 'granted' AND remaining_cents IS NOT NULL AND expires_at < ?"#,
    )
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Panel view: all live grants (oldest first) followed by the most recent
/// `recent_limit` consumed/expired rows (newest first) as history.
pub async fn list_grants_for_panel(pool: &SqlitePool, recent_limit: i64) -> Result<Vec<GrantRow>> {
    let active: Vec<GrantRowTuple> = sqlx::query_as(&format!(
        "SELECT {GRANT_COLS} FROM approvals WHERE status = 'granted' ORDER BY created_at ASC"
    ))
    .fetch_all(pool)
    .await?;
    let recent: Vec<GrantRowTuple> = sqlx::query_as(&format!(
        "SELECT {GRANT_COLS} FROM approvals WHERE status IN ('consumed','expired')
         ORDER BY resolved_at DESC LIMIT ?"
    ))
    .bind(recent_limit)
    .fetch_all(pool)
    .await?;
    active.into_iter().chain(recent).map(grant_from_tuple).collect()
}
