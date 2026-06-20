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
use spendwall_audit::approvals::{
    expire_granted, expire_stale, list_grants_for_panel, list_pending, mark_resolved, ResolveAction,
};

#[derive(Debug, Serialize)]
pub struct ApprovalsList {
    pub rows: Vec<ApprovalSummary>,
    pub grants: Vec<GrantSummary>,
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
    /// What a grant would authorize — shown before the human clicks.
    pub scope_predicate: serde_json::Value,
    pub valid_for_seconds: i64,
}

#[derive(Debug, Serialize)]
pub struct GrantSummary {
    pub id: String,
    pub agent_id: String,
    pub requested_action: String,
    pub scope_predicate: serde_json::Value,
    pub estimated_cost_cents: i64,
    pub remaining_cents: Option<i64>,
    pub expires_at: String,
    pub status: String,
}

fn parse_scope(json: &str) -> serde_json::Value {
    serde_json::from_str(json).unwrap_or_else(|_| serde_json::json!({}))
}

pub async fn get_approvals(State(s): State<AppState>) -> Response {
    // Opportunistically expire stale approvals before listing so the UI never
    // shows rows whose TTL has already elapsed.
    if let Err(e) = expire_stale(s.audit.pool()).await {
        tracing::warn!("expire_stale: {e}");
    }
    if let Err(e) = expire_granted(s.audit.pool()).await {
        tracing::warn!("expire_granted: {e}");
    }
    let rows = match list_pending(s.audit.pool()).await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("list_pending: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "audit error").into_response();
        }
    };
    let grants = match list_grants_for_panel(s.audit.pool(), 20).await {
        Ok(g) => g,
        Err(e) => {
            tracing::error!("list_grants_for_panel: {e}");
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
            scope_predicate: parse_scope(&r.scope_predicate_json),
            valid_for_seconds: r.valid_for_seconds,
        })
        .collect();
    let grant_summaries = grants
        .into_iter()
        .map(|g| GrantSummary {
            id: g.id,
            agent_id: g.agent_id,
            requested_action: g.requested_action,
            scope_predicate: parse_scope(&g.scope_predicate_json),
            estimated_cost_cents: g.estimated_cost_cents,
            remaining_cents: g.remaining_cents,
            expires_at: g.expires_at.to_rfc3339(),
            status: g.status,
        })
        .collect();
    Json(ApprovalsList { rows: summaries, grants: grant_summaries }).into_response()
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
    user: Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>,
    Json(body): Json<ResolveBody>,
) -> Response {
    // CSRF is enforced by the global `require_csrf` middleware applied in
    // `server::build_router` — non-GET requests without a valid token never
    // reach this handler.
    //
    // Tier 2 §4: resolving an approval is member-or-admin (viewer blocked).
    if let Err(resp) = crate::authz::require_member_or_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    // Tier 2 §4 / step 7: a member may resolve only approvals for an agent in
    // their team; admin is unrestricted. Resolve the approval's agent → team via
    // agent_assignments. An unknown approval or an unassigned agent → None
    // (admin-only); a member then gets 403 (the approval itself 404s later if
    // truly absent, but team gating is fail-closed first).
    let appr_team = match spendwall_audit::approvals::get_agent_id(s.audit.pool(), &id).await {
        Ok(Some(agent)) => s.teams.agent_assignments().await.ok().and_then(|m| m.get(&agent).copied()),
        _ => None,
    };
    if let Err(resp) = crate::authz::require_team_manage(user.as_ref().map(|e| &e.0), appr_team) {
        return resp;
    }
    let action = match body.action.as_str() {
        "granted" | "grant" => ResolveAction::Granted,
        "denied" | "deny" => ResolveAction::Denied,
        _ => return (StatusCode::BAD_REQUEST, "invalid action").into_response(),
    };
    let decision = match action {
        ResolveAction::Granted => "granted",
        ResolveAction::Denied => "denied",
    };
    let resolver = user.map(|axum::extract::Extension(u)| u.user_id.to_string());
    if let Err(e) = mark_resolved(s.audit.pool(), &id, action, resolver.as_deref()).await {
        tracing::error!("mark_resolved: {e}");
        return (StatusCode::INTERNAL_SERVER_ERROR, "audit error").into_response();
    }
    s.events.send(crate::PanelEvent::ApprovalResolved { approval_id: id.clone(), decision: decision.into() });
    if let Some(reason) = body.reason.as_deref() {
        tracing::info!(approval_id = %id, decision = decision, reason = reason, "approval resolved");
    } else {
        tracing::info!(approval_id = %id, decision = decision, "approval resolved");
    }
    (StatusCode::OK, Json(serde_json::json!({"id": id, "decision": decision, "resolved": true})))
        .into_response()
}
