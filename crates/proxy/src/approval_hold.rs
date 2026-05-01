//! Hold-and-poll consumer for `PolicyDecision::ApprovalRequired`
//! (Plan-2 Phase 4 Task 26).
//!
//! When the policy engine returns `ApprovalRequired`, the proxy doesn't
//! immediately reject the request. Instead it inserts a pending row into
//! the `approvals` table, broadcasts `PanelEvent::ApprovalCreated` so the
//! UI can prompt the human, then polls `audit::approvals::get_status` at
//! 100ms intervals until the row leaves the `pending` state or the TTL
//! elapses. The three terminal states map to `HoldOutcome::Granted /
//! Denied / Timeout`.

use anyhow::Result;
use chrono::{Duration as ChronoDuration, Utc};
use spendwall_audit::approvals::{get_status, insert_pending, ApprovalRow};
use spendwall_core::AgentId;
use spendwall_panel::{PanelEvent, PanelEventSender};
use sqlx::SqlitePool;
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldOutcome {
    Granted,
    Denied,
    Timeout,
}

/// Insert a pending approval, broadcast `ApprovalCreated`, then poll the DB
/// every 100ms for up to `ttl`. Returns the terminal `HoldOutcome`.
pub async fn create_and_wait(
    pool: &SqlitePool,
    agent_id: &AgentId,
    requested_action: &str,
    estimated_cents: i64,
    scope_predicate_json: String,
    ttl: Duration,
    events: &PanelEventSender,
) -> Result<HoldOutcome> {
    // UUIDv7 is time-ordered; prefix mirrors the panel/SDK naming convention.
    let id = format!("swa_{}", Uuid::now_v7());
    let row = ApprovalRow {
        id: id.clone(),
        created_at: Utc::now(),
        agent_id: agent_id.to_string(),
        requested_action: requested_action.into(),
        estimated_cost_cents: estimated_cents,
        justification: None,
        scope_predicate_json,
        ttl_seconds: ttl.as_secs() as i64,
        expires_at: Utc::now() + ChronoDuration::from_std(ttl)?,
    };
    insert_pending(pool, &row).await?;
    events.send(PanelEvent::ApprovalCreated { approval_id: id.clone() });

    let deadline = std::time::Instant::now() + ttl;
    while std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let status = get_status(pool, &id).await?;
        match status.as_deref() {
            Some("granted") => {
                events.send(PanelEvent::ApprovalResolved {
                    approval_id: id.clone(),
                    decision: "granted".into(),
                });
                return Ok(HoldOutcome::Granted);
            }
            Some("denied") => {
                events.send(PanelEvent::ApprovalResolved {
                    approval_id: id.clone(),
                    decision: "denied".into(),
                });
                return Ok(HoldOutcome::Denied);
            }
            Some("timeout") => {
                // Expirer task swept the row before we noticed the TTL.
                return Ok(HoldOutcome::Timeout);
            }
            _ => {}
        }
    }
    Ok(HoldOutcome::Timeout)
}
