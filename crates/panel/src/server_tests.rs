use super::server::*;
use crate::AppState;

#[tokio::test]
async fn health_endpoint_returns_ok() {
    let state = AppState::for_test().await;
    let app = build_router(state);
    let resp = axum_test::TestServer::new(app).unwrap().get("/api/health").await;
    resp.assert_status_ok();
    resp.assert_text("ok");
}
