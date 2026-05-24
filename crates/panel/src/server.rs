use crate::AppState;
use axum::{
    middleware,
    routing::{get, post},
    Router,
};

pub fn build_router(state: AppState) -> Router {
    let csrf_arc = state.csrf.clone();
    Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/auth/check", get(crate::login::auth_check))
        .route("/api/auth/setup", post(crate::login::setup))
        .route("/api/auth/login", post(crate::login::login))
        .route("/api/auth/logout", post(crate::login::logout))
        .route("/api/kill_switch", post(crate::routes::post_kill_switch))
        .route("/api/spend/period_total", get(crate::routes::period_total))
        .route("/api/spend/per_agent", get(crate::routes::per_agent))
        .route("/api/spend/recent", get(crate::routes::recent_non_allowed))
        .route("/api/approvals", get(crate::approvals::get_approvals))
        .route("/api/approvals/{id}/resolve", post(crate::approvals::post_resolve))
        .route("/api/events", get(crate::ws::ws_handler))
        .fallback(crate::assets::spa_or_asset)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::auth::require_session,
        ))
        .layer(middleware::from_fn(crate::auth::require_csrf))
        .layer(axum::Extension(csrf_arc))
        // `require_loopback` currently blocks all non-loopback connections, which means
        // the login endpoint is only reachable via the loopback opt-in path (e.g. the
        // test header or a loopback-bound socket). Relaxing this for multi-host Docker
        // deployments — i.e. a conditional loopback bypass + trusted X-Forwarded-For —
        // is an explicit dependency of the Docker sub-project.
        .layer(middleware::from_fn(crate::loopback::require_loopback))
        .with_state(state)
}
