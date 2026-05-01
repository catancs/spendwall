use super::auth::BearerStore;
use super::routes::{build_router, SdkApiState};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use spendwall_audit::AuditWriter;
use spendwall_policy::{types::PolicyState, PolicyEngine};
use std::sync::Arc;
use tower::ServiceExt;

async fn test_state() -> SdkApiState {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let audit_tx = handle.sender();
    std::mem::forget(dir);
    SdkApiState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(audit_tx),
        bearer: BearerStore::from_iter(["swk_test".to_string()]),
    }
}

#[tokio::test]
async fn policy_check_returns_allowed_when_no_caps_match() {
    let app = build_router(test_state().await);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/policy/check")
        .header("authorization", "Bearer swk_test")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"agent_id":"a1","provider":"openai","model":"gpt-4o","tags":{},"estimated_cost_cents":10}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["decision"], "allowed");
}

#[tokio::test]
async fn policy_check_rejects_missing_bearer() {
    let app = build_router(test_state().await);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/policy/check")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"agent_id":"a1","provider":"openai","model":"gpt-4o","tags":{},"estimated_cost_cents":10}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}
