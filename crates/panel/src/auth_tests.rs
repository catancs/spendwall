use crate::server::build_router;
use crate::AppState;
use axum::http::StatusCode;

#[tokio::test]
async fn auth_check_returns_open_with_csrf() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/auth/check").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["mode"], "open");
    assert_eq!(json["user"], serde_json::Value::Null);
    let token = json["csrf_token"].as_str().unwrap();
    assert!(token.len() >= 32);
}

#[tokio::test]
async fn csrf_required_on_mutating_endpoint() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server
        .post("/api/kill_switch")
        .json(&serde_json::json!({ "scope": "global", "on": true, "reason": "test" }))
        .await;
    assert_eq!(resp.status_code(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn csrf_accepts_valid_token() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let token = server.get("/api/auth/check").await.json::<serde_json::Value>()["csrf_token"]
        .as_str()
        .unwrap()
        .to_string();
    let resp = server
        .post("/api/kill_switch")
        .add_header("x-csrf-token", token)
        .json(&serde_json::json!({ "scope": "global", "on": true, "reason": "test" }))
        .await;
    resp.assert_status_ok();
}
