use crate::server::build_router;
use crate::AppState;

#[tokio::test]
async fn root_returns_embedded_index() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/").await;
    resp.assert_status_ok();
    assert!(resp.text().contains("<title>Spendwall</title>"));
}

#[tokio::test]
async fn unknown_route_falls_back_to_index() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/some/spa/route").await;
    resp.assert_status_ok();
    assert!(resp.text().contains("<title>Spendwall</title>"));
}

#[tokio::test]
async fn embedded_index_includes_react_root() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/").await;
    resp.assert_status_ok();
    let body = resp.text();
    assert!(body.contains("<div id=\"root\""));
}
