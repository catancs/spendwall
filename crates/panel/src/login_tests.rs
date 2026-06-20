use crate::client_context::ClientContext;
use crate::login::current_auth_state;
use crate::state::AppState;

#[tokio::test]
async fn check_reports_open_then_login_after_first_user() {
    let st = AppState::for_test().await;
    // No users, Auto mode. for_test binds conceptually to loopback => "open".
    let v = current_auth_state(&st).await;
    assert_eq!(v.as_str(), "open");

    st.users.create("admin", "passwordpassword", spendwall_auth::Role::Admin).await.unwrap();
    let v = current_auth_state(&st).await;
    assert_eq!(v.as_str(), "login");
}

#[tokio::test]
async fn setup_from_trusted_proxy_forwarded_client_is_non_loopback() {
    // A trusted-proxy-forwarded request resolves to a non-loopback client ip,
    // so the bootstrap gate (T25) will apply. Here we only assert the handler
    // reads ctx.ip (no ConnectInfo poking remains).
    let ctx = ClientContext::resolve(
        Some("172.28.0.5".parse().unwrap()),
        &{
            let mut h = axum::http::HeaderMap::new();
            h.insert("x-forwarded-for", "203.0.113.9".parse().unwrap());
            h
        },
        &["172.28.0.0/16".parse().unwrap()][..],
    );
    assert_eq!(ctx.ip, "203.0.113.9".parse::<std::net::IpAddr>().unwrap());
    assert!(!ctx.ip.is_loopback());
}
