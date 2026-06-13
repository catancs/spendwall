use crate::server::build_router;
use crate::AppState;
use axum::http::StatusCode;
use chrono::{Duration, Utc};
use spendwall_audit::approvals::{insert_pending, mark_resolved, ApprovalRow, ResolveAction};

async fn seed_pending(state: &AppState, id: &str) {
    let row = ApprovalRow {
        id: id.into(),
        created_at: Utc::now(),
        agent_id: "agent-1".into(),
        requested_action: "openai/gpt-4o".into(),
        estimated_cost_cents: 500,
        justification: Some("test".into()),
        scope_predicate_json: "{}".into(),
        ttl_seconds: 300,
        expires_at: Utc::now() + Duration::seconds(300),
        valid_for_seconds: 600,
    };
    insert_pending(state.audit.pool(), &row).await.unwrap();
}

async fn seed_expired(state: &AppState, id: &str) {
    let row = ApprovalRow {
        id: id.into(),
        created_at: Utc::now() - Duration::seconds(3600),
        agent_id: "agent-1".into(),
        requested_action: "x".into(),
        estimated_cost_cents: 1,
        justification: None,
        scope_predicate_json: "{}".into(),
        ttl_seconds: 60,
        expires_at: Utc::now() - Duration::seconds(3540),
        valid_for_seconds: 600,
    };
    insert_pending(state.audit.pool(), &row).await.unwrap();
}

#[tokio::test]
async fn get_approvals_returns_pending_list() {
    let state = AppState::for_test().await;
    seed_pending(&state, "swa_p1").await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/approvals").await;
    resp.assert_status_ok();
    let v = resp.json::<serde_json::Value>();
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "swa_p1");
    assert_eq!(rows[0]["agent_id"], "agent-1");
    assert_eq!(rows[0]["estimated_cost_cents"], 500);
    // Pending rows now carry scope + validity for the grant-time UI.
    assert!(rows[0]["scope_predicate"].is_object());
    assert_eq!(rows[0]["valid_for_seconds"], 600);
    // The response now always carries a (possibly empty) grants list.
    assert!(v["grants"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn get_approvals_surfaces_active_grants() {
    let state = AppState::for_test().await;
    seed_pending(&state, "swa_g1").await;
    // Grant it: arms remaining_cents and re-arms expires_at to the consume-by window.
    mark_resolved(state.audit.pool(), "swa_g1", ResolveAction::Granted, Some("7")).await.unwrap();
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/approvals").await;
    resp.assert_status_ok();
    let v = resp.json::<serde_json::Value>();
    assert!(v["rows"].as_array().unwrap().is_empty(), "granted row leaves the pending list");
    let grants = v["grants"].as_array().unwrap();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0]["id"], "swa_g1");
    assert_eq!(grants[0]["agent_id"], "agent-1");
    assert_eq!(grants[0]["status"], "granted");
    assert_eq!(grants[0]["remaining_cents"], 500);
    assert!(grants[0]["scope_predicate"].is_object());
}

#[tokio::test]
async fn get_approvals_opportunistically_expires_stale_rows() {
    let state = AppState::for_test().await;
    seed_pending(&state, "swa_live").await;
    seed_expired(&state, "swa_dead").await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/approvals").await;
    resp.assert_status_ok();
    let v = resp.json::<serde_json::Value>();
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "stale row should be filtered");
    assert_eq!(rows[0]["id"], "swa_live");
}

#[tokio::test]
async fn post_resolve_grants_approval_and_emits_ws_event() {
    let state = AppState::for_test().await;
    seed_pending(&state, "swa_r1").await;
    let mut rx = state.events.subscribe();
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();

    // Mint a CSRF token via the auth route.
    let token = server.get("/api/auth/check").await.json::<serde_json::Value>()["csrf_token"]
        .as_str()
        .unwrap()
        .to_string();

    let resp = server
        .post("/api/approvals/swa_r1/resolve")
        .add_header("x-csrf-token", token)
        .json(&serde_json::json!({"action":"granted","reason":"ok"}))
        .await;
    resp.assert_status_ok();
    let body = resp.json::<serde_json::Value>();
    assert_eq!(body["id"], "swa_r1");
    assert_eq!(body["decision"], "granted");
    assert_eq!(body["resolved"], true);

    let ev = tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv())
        .await
        .expect("ws event")
        .expect("event");
    match ev {
        crate::PanelEvent::ApprovalResolved { approval_id, decision } => {
            assert_eq!(approval_id, "swa_r1");
            assert_eq!(decision, "granted");
        }
        other => panic!("expected ApprovalResolved, got {other:?}"),
    }
}

#[tokio::test]
async fn post_resolve_denies_approval_and_emits_ws_event() {
    let state = AppState::for_test().await;
    seed_pending(&state, "swa_d1").await;
    let mut rx = state.events.subscribe();
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let token = server.get("/api/auth/check").await.json::<serde_json::Value>()["csrf_token"]
        .as_str()
        .unwrap()
        .to_string();

    let resp = server
        .post("/api/approvals/swa_d1/resolve")
        .add_header("x-csrf-token", token)
        .json(&serde_json::json!({"action":"denied","reason":"no"}))
        .await;
    resp.assert_status_ok();

    let ev = tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv())
        .await
        .expect("ws event")
        .expect("event");
    match ev {
        crate::PanelEvent::ApprovalResolved { approval_id, decision } => {
            assert_eq!(approval_id, "swa_d1");
            assert_eq!(decision, "denied");
        }
        other => panic!("expected ApprovalResolved, got {other:?}"),
    }
}

#[tokio::test]
async fn post_resolve_without_csrf_is_rejected() {
    let state = AppState::for_test().await;
    seed_pending(&state, "swa_csrf").await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    // No CSRF header → middleware blocks before our handler runs.
    let resp =
        server.post("/api/approvals/swa_csrf/resolve").json(&serde_json::json!({"action":"granted"})).await;
    assert_eq!(resp.status_code(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn post_resolve_rejects_unknown_action() {
    let state = AppState::for_test().await;
    seed_pending(&state, "swa_bad").await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let token = server.get("/api/auth/check").await.json::<serde_json::Value>()["csrf_token"]
        .as_str()
        .unwrap()
        .to_string();
    let resp = server
        .post("/api/approvals/swa_bad/resolve")
        .add_header("x-csrf-token", token)
        .json(&serde_json::json!({"action":"maybe"}))
        .await;
    assert_eq!(resp.status_code(), StatusCode::BAD_REQUEST);
}
