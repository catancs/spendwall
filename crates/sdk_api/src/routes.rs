use crate::auth::{verify_bearer, BearerStore};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use spendwall_audit::AuditEventTx;
use spendwall_core::AgentId;
use spendwall_policy::evaluate::SpendRequest;
use spendwall_policy::PolicyEngine;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone)]
pub struct SdkApiState {
    pub policy: PolicyEngine,
    pub audit_tx: Arc<AuditEventTx>,
    pub bearer: BearerStore,
}

#[derive(Debug, Deserialize)]
pub struct PolicyCheckRequest {
    pub agent_id: String,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub tags: HashMap<String, String>,
    pub estimated_cost_cents: i64,
}

#[derive(Debug, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PolicyCheckResponse {
    Allowed { alert_caps: Vec<String> },
    Blocked { cap_id: String, projected_cents: i64, limit_cents: i64 },
    ApprovalRequired { approval_caps: Vec<String> },
}

pub fn build_router(state: SdkApiState) -> Router {
    Router::new()
        .route("/v1/policy/check", post(policy_check))
        .route("/v1/spend/observe", post(spend_observe_stub))
        .route("/v1/about", get(about_stub))
        .with_state(state)
}

fn auth_check(headers: &HeaderMap, bearer: &BearerStore) -> Result<(), Response> {
    let h = headers.get("authorization").and_then(|v| v.to_str().ok());
    if !verify_bearer(bearer, h) {
        return Err((StatusCode::UNAUTHORIZED, "unauthorized").into_response());
    }
    Ok(())
}

async fn policy_check(
    State(s): State<SdkApiState>,
    headers: HeaderMap,
    Json(req): Json<PolicyCheckRequest>,
) -> Response {
    if let Err(r) = auth_check(&headers, &s.bearer) {
        return r;
    }
    let agent_id = match AgentId::parse(&req.agent_id) {
        Ok(a) => a,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid agent_id").into_response(),
    };
    let sr = SpendRequest {
        agent_id,
        provider: req.provider,
        model: req.model,
        tags: req.tags,
        estimated_cost_cents: req.estimated_cost_cents,
    };
    let decision = match s.policy.evaluate(sr).await {
        Ok(d) => d,
        Err(_) => {
            // Fail-open: policy unavailable → allow with no alerts.
            return Json(PolicyCheckResponse::Allowed { alert_caps: vec![] }).into_response();
        }
    };
    use spendwall_core::PolicyDecision::*;
    let resp = match decision {
        Allowed { alert_caps } => PolicyCheckResponse::Allowed {
            alert_caps: alert_caps.into_iter().map(|c| c.to_string()).collect(),
        },
        Blocked { cap_id, projected_cents, limit_cents, .. } => PolicyCheckResponse::Blocked {
            cap_id: cap_id.to_string(),
            projected_cents,
            limit_cents,
        },
        ApprovalRequired { approval_caps, .. } => PolicyCheckResponse::ApprovalRequired {
            approval_caps: approval_caps.into_iter().map(|c| c.to_string()).collect(),
        },
    };
    Json(resp).into_response()
}

async fn spend_observe_stub() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn about_stub() -> Json<serde_json::Value> {
    Json(serde_json::json!({}))
}
