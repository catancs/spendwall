//! Shared human-in-the-loop approval engine. Inserts a pending approval,
//! broadcasts `PanelEvent::ApprovalCreated`, then polls the DB every 100ms
//! until the row reaches a terminal status or its TTL elapses. The single
//! owner of the hold/poll loop, used by both the proxy (inline
//! `ApprovalRequired` holds) and the SDK API (`request_preapproval`).
//!
//! This engine does NOT fire Slack alerts — callers fire their own,
//! appropriately-shaped alert (the proxy's is cap-specific; the MCP
//! pre-approval's is not).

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
/// every 100ms for up to `ttl`. Returns the generated approval id and the
/// terminal `HoldOutcome`.
#[allow(clippy::too_many_arguments)]
pub async fn create_and_wait(
    pool: &SqlitePool,
    agent_id: &AgentId,
    requested_action: &str,
    estimated_cents: i64,
    justification: Option<String>,
    scope_predicate_json: String,
    ttl: Duration,
    events: &PanelEventSender,
) -> Result<(String, HoldOutcome)> {
    // UUIDv7 is time-ordered; prefix mirrors the panel/SDK naming convention.
    let id = format!("swa_{}", Uuid::now_v7());
    let row = ApprovalRow {
        id: id.clone(),
        created_at: Utc::now(),
        agent_id: agent_id.to_string(),
        requested_action: requested_action.into(),
        estimated_cost_cents: estimated_cents,
        justification,
        scope_predicate_json,
        ttl_seconds: ttl.as_secs() as i64,
        valid_for_seconds: 3600,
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
                return Ok((id, HoldOutcome::Granted));
            }
            Some("denied") => {
                events.send(PanelEvent::ApprovalResolved {
                    approval_id: id.clone(),
                    decision: "denied".into(),
                });
                return Ok((id, HoldOutcome::Denied));
            }
            Some("timeout") => return Ok((id, HoldOutcome::Timeout)),
            _ => {}
        }
    }
    Ok((id, HoldOutcome::Timeout))
}

#[cfg(test)]
mod tests;
