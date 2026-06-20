use crate::AppState;
use axum::{
    middleware,
    routing::{delete, get, post},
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
        .route("/api/auth/oidc/login", get(crate::oidc::oidc_login))
        .route("/api/auth/oidc/callback", get(crate::oidc::oidc_callback))
        .route("/api/kill_switch", get(crate::routes::get_kill_switch).post(crate::routes::post_kill_switch))
        .route("/api/spend/period_total", get(crate::routes::period_total))
        .route("/api/spend/per_agent", get(crate::routes::per_agent))
        .route("/api/spend/recent", get(crate::routes::recent_non_allowed))
        .route("/api/spend/per_app", get(crate::routes::per_app))
        .route("/api/spend/series", get(crate::routes::series))
        .route("/api/spend/by_model", get(crate::routes::by_model))
        .route("/api/spend/by_provider", get(crate::routes::by_provider))
        .route("/api/spend/by_key", get(crate::routes::by_key))
        .route("/api/spend/outcomes", get(crate::routes::outcomes))
        .route("/api/spend/latency", get(crate::routes::latency))
        .route("/api/spend/export.csv", get(crate::routes::export_csv))
        .route("/api/spend/events", get(crate::routes::spend_events))
        .route("/api/approvals", get(crate::approvals::get_approvals))
        .route("/api/approvals/{id}/resolve", post(crate::approvals::post_resolve))
        .route("/api/anomalies", get(crate::anomalies::get_anomalies))
        .route("/api/forecast", get(crate::routes::forecast))
        .route("/api/caps", get(crate::routes::get_caps).post(crate::routes::put_cap))
        .route("/api/caps/{id}", delete(crate::routes::delete_cap))
        .route("/api/gateway", get(crate::routes::get_gateway).put(crate::routes::put_gateway))
        .route("/api/ratelimits", get(crate::routes::get_ratelimits))
        .route("/api/keys", get(crate::routes::get_keys).post(crate::routes::put_key))
        .route("/api/keys/{id}", delete(crate::routes::delete_key))
        .route("/api/config/alerts", get(crate::routes::get_alerts).put(crate::routes::put_alerts))
        .route("/api/labels", get(crate::routes::get_labels).put(crate::routes::put_labels))
        .route("/api/alerts/test", post(crate::routes::post_test_alert))
        // Tier 2 Phase 2A: admin team-management surface.
        .route("/api/teams", get(crate::teams_routes::list_teams).post(crate::teams_routes::create_team))
        .route("/api/teams/{id}", delete(crate::teams_routes::delete_team))
        .route(
            "/api/teams/{id}/members",
            get(crate::teams_routes::list_members).post(crate::teams_routes::add_member),
        )
        .route("/api/teams/{id}/members/{user_id}", delete(crate::teams_routes::remove_member))
        .route(
            "/api/agent_assignments",
            get(crate::teams_routes::list_assignments).post(crate::teams_routes::assign_agent),
        )
        .route("/api/agent_assignments/{agent_id}", delete(crate::teams_routes::unassign_agent))
        // Tier 2: admin user role-management surface (closes the RBAC admin gap).
        .route("/api/users", get(crate::users_routes::list_users))
        .route("/api/users/{username}/role", post(crate::users_routes::set_role))
        .route("/api/events", get(crate::ws::ws_handler))
        .fallback(crate::assets::spa_or_asset)
        .layer(axum::middleware::from_fn_with_state(state.clone(), crate::auth::require_session))
        .layer(middleware::from_fn(crate::auth::require_csrf))
        .layer(axum::Extension(csrf_arc))
        // Access guard: allows loopback + trusted-proxy peers, and refuses to
        // serve Open (no-auth) mode to any non-loopback client.
        .layer(axum::middleware::from_fn_with_state(state.clone(), crate::loopback::require_access))
        // OUTERMOST: resolve ClientContext first so every inner layer + handler
        // reads one audited (ip, is_https, peer_allowed). Layers apply
        // bottom-up, so this last `.layer()` runs first.
        .layer(axum::middleware::from_fn_with_state(state.clone(), crate::client_context::client_context))
        .with_state(state)
}
