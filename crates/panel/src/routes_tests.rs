use crate::server::build_router;
use crate::AppState;

#[tokio::test]
async fn period_total_returns_zero_on_empty_db() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/period_total?since_minutes=60").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["total_cents"], 0);
}

#[tokio::test]
async fn per_agent_returns_empty_array_on_empty_db() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/per_agent?since_minutes=60&limit=10").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert!(json["rows"].as_array().unwrap().is_empty());
}
