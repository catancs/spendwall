use crate::server::build_router;
use crate::AppState;

#[tokio::test]
async fn root_returns_embedded_index() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/").await;
    resp.assert_status_ok();
    assert!(resp.text().contains("<title>Spendwall"));
}

#[tokio::test]
async fn unknown_route_falls_back_to_index() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/some/spa/route").await;
    resp.assert_status_ok();
    assert!(resp.text().contains("<title>Spendwall"));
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

/// Guards the blank-panel regression: the tracked index.html must point at a JS
/// bundle that is actually embedded, not one that falls through to the SPA
/// index.html fallback (which a browser rejects as a module script).
#[tokio::test]
async fn index_script_bundle_is_served_as_javascript() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let index = server.get("/").await.text();
    let script = index
        .split("src=\"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .find(|src| src.starts_with("/assets/") && src.ends_with(".js"))
        .expect("index.html references an /assets/*.js bundle");

    let resp = server.get(script).await;
    resp.assert_status_ok();
    let content_type = resp.header("content-type");
    assert!(
        content_type.to_str().unwrap().contains("javascript"),
        "{script} served as {content_type:?}; run `npm --prefix ui run build`"
    );
    assert!(!resp.text().trim_start().starts_with("<!doctype"));
    assert!(!resp.as_bytes().is_empty());
}
