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
///
/// `valid_for_seconds` is the grant's consume-by window — how long the armed
/// budget stays drawable after a human grants it. It is unused unless a human
/// grants (on grant, `mark_resolved` re-arms `expires_at` to
/// `now + valid_for_seconds`).
#[allow(clippy::too_many_arguments)]
pub async fn create_and_wait(
    pool: &SqlitePool,
    agent_id: &AgentId,
    requested_action: &str,
    estimated_cents: i64,
    justification: Option<String>,
    scope_predicate_json: String,
    ttl: Duration,
    valid_for_seconds: i64,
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
        valid_for_seconds,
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

use spendwall_audit::approvals::{
    cas_decrement, get_grant, insert_consumption, list_consumable, ConsumptionRow,
};
use spendwall_core::{ScopeAxes, ScopePredicate};

/// Which enforcement surface drew the budget — recorded on the
/// consumption row for the audit trail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumptionSource {
    Proxy,
    SdkCheck,
    InlineHold,
}

impl ConsumptionSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Proxy => "proxy",
            Self::SdkCheck => "sdk_check",
            Self::InlineHold => "inline_hold",
        }
    }
}

/// A successful budget draw against a granted pre-approval.
#[derive(Debug, Clone)]
pub struct Consumption {
    pub approval_id: String,
    pub consumption_id: String,
    pub amount_cents: i64,
    pub remaining_cents: i64,
    pub exhausted: bool,
}

/// Try to satisfy an ApprovalRequired decision from a live grant.
///
/// Candidates are the agent's armed, unexpired granted rows oldest-first
/// (FIFO). Predicates are matched in Rust (`ScopePredicate::matches`) —
/// an unparseable predicate is skipped fail-closed. The draw itself is a
/// CAS UPDATE; a lost race falls through to the next candidate. Returns
/// `None` when nothing matches/covers — the caller falls back to today's
/// behavior (inline hold / `approval_required` response).
pub async fn try_consume(
    pool: &SqlitePool,
    events: &PanelEventSender,
    axes: &ScopeAxes,
    cost_cents: i64,
    request_id: Option<&str>,
    source: ConsumptionSource,
) -> Result<Option<Consumption>> {
    if cost_cents < 0 {
        return Ok(None);
    }
    for grant in list_consumable(pool, &axes.agent_id).await? {
        let predicate: ScopePredicate = match serde_json::from_str(&grant.scope_predicate_json) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(approval_id = %grant.id, error = %e,
                    "unparseable grant scope predicate; skipping (fail-closed)");
                continue;
            }
        };
        if !predicate.matches(axes) {
            continue;
        }
        if grant.remaining_cents.unwrap_or(0) < cost_cents {
            continue;
        }
        let Some(res) = cas_decrement(pool, &grant.id, cost_cents, request_id).await? else {
            continue; // lost the race or expired mid-flight — next candidate
        };
        // Deliberately NOT wrapped in a transaction with the decrement above:
        // `cas_decrement` lives in the audit crate over `&SqlitePool`, so a
        // shared `Transaction` would ripple that whole API. A crash in the
        // sub-millisecond window between draw and insert leaves budget spent
        // with no consumption row — a fail-safe outcome for a budget system
        // (the grant is over-counted, never over-spent), so this is accepted.
        let consumption_id = format!("swc_{}", Uuid::now_v7());
        insert_consumption(
            pool,
            &ConsumptionRow {
                id: consumption_id.clone(),
                approval_id: grant.id.clone(),
                request_id: request_id.map(str::to_string),
                amount_cents: cost_cents,
                consumed_at: Utc::now(),
                source: source.as_str().into(),
            },
        )
        .await?;
        events.send(PanelEvent::ApprovalConsumed {
            approval_id: grant.id.clone(),
            remaining_cents: res.remaining_cents,
        });
        return Ok(Some(Consumption {
            approval_id: grant.id,
            consumption_id,
            amount_cents: cost_cents,
            remaining_cents: res.remaining_cents,
            exhausted: res.exhausted,
        }));
    }
    Ok(None)
}

/// Fully drain the grant created by an inline proxy hold the moment the
/// human grants it — the human approved THIS request, not a standing
/// budget. Failure is logged, never propagated: the request proceeds
/// either way (it was human-approved); a lost CAS just means a parallel
/// draw beat us, affecting only consumption attribution.
pub async fn consume_inline_grant(
    pool: &SqlitePool,
    events: &PanelEventSender,
    approval_id: &str,
    request_id: &str,
) -> Result<()> {
    let Some(grant) = get_grant(pool, approval_id).await? else { return Ok(()) };
    if grant.status != "granted" {
        return Ok(());
    }
    let Some(remaining) = grant.remaining_cents else { return Ok(()) };
    match cas_decrement(pool, approval_id, remaining, Some(request_id)).await? {
        Some(res) => {
            let consumption_id = format!("swc_{}", Uuid::now_v7());
            insert_consumption(
                pool,
                &ConsumptionRow {
                    id: consumption_id,
                    approval_id: approval_id.into(),
                    request_id: Some(request_id.into()),
                    amount_cents: remaining,
                    consumed_at: Utc::now(),
                    source: ConsumptionSource::InlineHold.as_str().into(),
                },
            )
            .await?;
            events.send(PanelEvent::ApprovalConsumed {
                approval_id: approval_id.into(),
                remaining_cents: res.remaining_cents,
            });
        }
        None => {
            tracing::warn!(approval_id = %approval_id,
                "inline grant already drained by a parallel draw; proceeding (human-approved)");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
