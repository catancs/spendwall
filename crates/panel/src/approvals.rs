//! Panel HTTP routes for the approval flow (Plan-2 Phase 4).
//!
//! - `GET  /api/approvals` — opportunistically expires stale rows, returns the
//!   current pending list.
//! - `POST /api/approvals/:id/resolve` — CSRF-protected; transitions a pending
//!   approval to `granted`/`denied`, then broadcasts a
//!   `PanelEvent::ApprovalResolved` for live UI subscribers.

use crate::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use spendwall_audit::approvals::{expire_stale, list_pending, mark_resolved, ResolveAction};

#[derive(Debug, Serialize)]
pub struct ApprovalsList {
    pub rows: Vec<ApprovalSummary>,
}

#[derive(Debug, Serialize)]
pub struct ApprovalSummary {
    pub id: String,
    pub created_at: String,
    pub agent_id: String,
    pub requested_action: String,
    pub estimated_cost_cents: i64,
    pub justification: Option<String>,
    pub expires_at: String,
}

pub async fn get_approvals(State(s): State<AppState>) -> Response {
    // Opportunistically expire stale approvals before listing so the UI never
    // shows rows whose TTL has already elapsed.
    if let Err(e) = expire_stale(s.audit.pool()).await {
        tracing::warn!("expire_stale: {e}");
    }
    let rows = match list_pending(s.audit.pool()).await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("list_pending: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "audit error").into_response();
        }
    };
    let summaries = rows
        .into_iter()
        .map(|r| ApprovalSummary {
            id: r.id,
            created_at: r.created_at.to_rfc3339(),
            agent_id: r.agent_id,
            requested_action: r.requested_action,
            estimated_cost_cents: r.estimated_cost_cents,
            justification: r.justification,
            expires_at: r.expires_at.to_rfc3339(),
        })
        .collect();
    Json(ApprovalsList { rows: summaries }).into_response()
}

#[derive(Debug, Deserialize)]
pub struct ResolveBody {
    pub action: String,
    #[serde(default)]
    pub reason: Option<String>,
}

pub async fn post_resolve(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ResolveBody>,
) -> Response {
    // CSRF is enforced by the global `require_csrf` middleware applied in
    // `server::build_router` — non-GET requests without a valid token never
    // reach this handler.
    let action = match body.action.as_str() {
        "granted" | "grant" => ResolveAction::Granted,
        "denied" | "deny" => ResolveAction::Denied,
        _ => return (StatusCode::BAD_REQUEST, "invalid action").into_response(),
    };
    let decision = match action {
        ResolveAction::Granted => "granted",
        ResolveAction::Denied => "denied",
    };
    if let Err(e) = mark_resolved(s.audit.pool(), &id, action).await {
        tracing::error!("mark_resolved: {e}");
        return (StatusCode::INTERNAL_SERVER_ERROR, "audit error").into_response();
    }
    s.events.send(crate::PanelEvent::ApprovalResolved {
        approval_id: id.clone(),
        decision: decision.into(),
    });
    if let Some(reason) = body.reason.as_deref() {
        tracing::info!(approval_id = %id, decision = decision, reason = reason, "approval resolved");
    } else {
        tracing::info!(approval_id = %id, decision = decision, "approval resolved");
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({"id": id, "decision": decision, "resolved": true})),
    )
        .into_response()
}
