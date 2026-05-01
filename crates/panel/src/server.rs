use crate::AppState;
use axum::{middleware, routing::get, Router};

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .layer(middleware::from_fn(crate::loopback::require_loopback))
        .with_state(state)
}
