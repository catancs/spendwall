use crate::server::build_router;
use crate::state::AppState;
use axum::http::StatusCode;

async fn app_with_user() -> axum_test::TestServer {
    let st = AppState::for_test().await;
    st.users.create("admin", "passwordpassword").await.unwrap();
    let app = build_router(st);
    axum_test::TestServer::new(app).unwrap()
}

#[tokio::test]
async fn protected_route_401_without_session_in_login_mode() {
    let server = app_with_user().await;
    // Use loopback test-remote so require_loopback passes.
    let resp = server
        .get("/api/spend/period_total")
        .add_header("x-spendwall-test-remote", "127.0.0.1:1")
        .await;
    assert_eq!(resp.status_code(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn auth_check_is_exempt() {
    let server = app_with_user().await;
    let resp = server
        .get("/api/auth/check")
        .add_header("x-spendwall-test-remote", "127.0.0.1:1")
        .await;
    assert_eq!(resp.status_code(), StatusCode::OK);
}
