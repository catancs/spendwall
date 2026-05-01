use crate::AppState;
use axum::extract::State;
use axum::{
    middleware,
    routing::{get, post},
    Json, Router,
};
use serde_json::json;

pub fn build_router(state: AppState) -> Router {
    let csrf_arc = state.csrf.clone();
    Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/auth/check", get(auth_check))
        .route("/api/kill_switch", post(kill_switch))
        .route("/api/spend/period_total", get(crate::routes::period_total))
        .route("/api/spend/per_agent", get(crate::routes::per_agent))
        .route("/api/spend/recent", get(crate::routes::recent_non_allowed))
        .route("/api/approvals", get(crate::approvals::get_approvals))
        .route("/api/approvals/{id}/resolve", post(crate::approvals::post_resolve))
        .route("/api/events", get(crate::ws::ws_handler))
        .fallback(crate::assets::spa_or_asset)
        .layer(middleware::from_fn(crate::auth::require_csrf))
        .layer(axum::Extension(csrf_arc))
        .layer(middleware::from_fn(crate::loopback::require_loopback))
        .with_state(state)
}

async fn auth_check(State(s): State<AppState>) -> Json<serde_json::Value> {
    let token = s.csrf.issue();
    Json(json!({ "mode": "open", "user": serde_json::Value::Null, "csrf_token": token }))
}

#[derive(serde::Deserialize)]
pub struct KillSwitchReq {
    scope: String,
    #[serde(default)]
    reason: String,
}

async fn kill_switch(State(s): State<AppState>, Json(req): Json<KillSwitchReq>) -> Json<serde_json::Value> {
    if req.scope == "global" {
        let _ = s.policy.kill_switch_global(true, req.reason).await;
    }
    Json(json!({ "ok": true }))
}
