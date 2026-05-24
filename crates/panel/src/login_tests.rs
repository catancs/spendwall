use crate::login::current_auth_state;
use crate::state::AppState;

#[tokio::test]
async fn check_reports_open_then_login_after_first_user() {
    let st = AppState::for_test().await;
    // No users, Auto mode. for_test binds conceptually to loopback => "open".
    let v = current_auth_state(&st).await;
    assert_eq!(v.as_str(), "open");

    st.users.create("admin", "passwordpassword").await.unwrap();
    let v = current_auth_state(&st).await;
    assert_eq!(v.as_str(), "login");
}
