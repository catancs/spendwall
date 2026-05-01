use crate::server::build_router;
use crate::AppState;
use axum::http::StatusCode;

#[tokio::test]
async fn rejects_non_loopback_remote_in_open_mode() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/health")
        .add_header("X-Spendwall-Test-Remote", "203.0.113.42:1234")
        .await;
    assert_eq!(resp.status_code(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn allows_loopback_remote() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/health")
        .add_header("X-Spendwall-Test-Remote", "127.0.0.1:54321")
        .await;
    resp.assert_status_ok();
}
