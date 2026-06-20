use super::routes::{build_router, SdkApiState};
use super::uds::serve_uds;
use spendwall_audit::AuditWriter;
use spendwall_policy::{types::PolicyState, PolicyEngine};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

#[tokio::test]
async fn uds_listener_creates_socket_with_0600_mode() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("test.sock");

    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let (stripe_tx, _stripe_rx) = tokio::sync::mpsc::channel(64);
    let state = SdkApiState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(handle.sender()),
        bearer: spendwall_auth::new_handle(spendwall_auth::KeyStore::from_tokens(["swk_test".to_string()])),
        pricing: spendwall_config::PricingHandle::default(),
        stripe_secret: String::new(),
        stripe_tx,
        fail_open_on_policy_unavailable: true,
        users: spendwall_auth::UserStore::new(pool.clone()),
        sessions: spendwall_auth::SessionStore::new(pool.clone(), 86400),
        min_password_len: 12,
        pool: pool.clone(),
        events: spendwall_panel::PanelEventSender::new(),
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            vec![],
            pool.clone(),
            spendwall_alerts::DispatcherConfig::default(),
        )),
        anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
            spendwall_anomaly::AnomalyCfg::from_parts(
                false,
                0.3,
                3.0,
                20,
                std::time::Duration::from_secs(3600),
            ),
        )),
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
    };
    let app = build_router(state);
    let cancel = tokio_util::sync::CancellationToken::new();
    let server = tokio::spawn(serve_uds(
        sock.clone(),
        app,
        Arc::new(std::collections::HashMap::new()),
        cancel.clone(),
    ));

    // Wait up to 1s for socket to appear.
    for _ in 0..50 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(sock.exists(), "socket should be created");
    let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "expected 0600, got {:o}", mode);

    cancel.cancel();
    let _ = server.await;
}

#[tokio::test]
async fn uds_end_to_end_policy_check_via_unix_socket() {
    use hyperlocal::{UnixClientExt, UnixConnector, Uri as UnixUri};
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("test.sock");

    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let (stripe_tx, _stripe_rx) = tokio::sync::mpsc::channel(64);
    let state = SdkApiState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(handle.sender()),
        bearer: spendwall_auth::new_handle(spendwall_auth::KeyStore::from_tokens(["swk_e2e".to_string()])),
        pricing: spendwall_config::PricingHandle::default(),
        stripe_secret: String::new(),
        stripe_tx,
        fail_open_on_policy_unavailable: true,
        users: spendwall_auth::UserStore::new(pool.clone()),
        sessions: spendwall_auth::SessionStore::new(pool.clone(), 86400),
        min_password_len: 12,
        pool: pool.clone(),
        events: spendwall_panel::PanelEventSender::new(),
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            vec![],
            pool.clone(),
            spendwall_alerts::DispatcherConfig::default(),
        )),
        anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
            spendwall_anomaly::AnomalyCfg::from_parts(
                false,
                0.3,
                3.0,
                20,
                std::time::Duration::from_secs(3600),
            ),
        )),
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
    };
    let app = build_router(state);
    let cancel = tokio_util::sync::CancellationToken::new();
    let server = tokio::spawn(serve_uds(
        sock.clone(),
        app,
        Arc::new(std::collections::HashMap::new()),
        cancel.clone(),
    ));

    for _ in 0..50 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let client: hyper_util::client::legacy::Client<UnixConnector, http_body_util::Full<bytes::Bytes>> =
        hyper_util::client::legacy::Client::unix();
    let url: hyper::Uri = UnixUri::new(&sock, "/v1/policy/check").into();
    let body = r#"{"agent_id":"a1","provider":"openai","model":"gpt-4o","tags":{},"estimated_cost_cents":1}"#;
    let req = hyper::Request::builder()
        .method("POST")
        .uri(url)
        .header("authorization", "Bearer swk_e2e")
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(body)))
        .unwrap();

    let resp = client.request(req).await.unwrap();
    assert_eq!(resp.status(), 200);

    cancel.cancel();
    let _ = server.await;
}

#[tokio::test]
async fn user_create_and_list_over_uds_requires_bearer() {
    use hyperlocal::{UnixClientExt, UnixConnector, Uri as UnixUri};
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("t.sock");
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let (stripe_tx, _rx) = tokio::sync::mpsc::channel(64);
    let state = SdkApiState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(handle.sender()),
        bearer: spendwall_auth::new_handle(spendwall_auth::KeyStore::from_tokens(["swk_e2e".to_string()])),
        pricing: spendwall_config::PricingHandle::default(),
        stripe_secret: String::new(),
        stripe_tx,
        fail_open_on_policy_unavailable: true,
        users: spendwall_auth::UserStore::new(pool.clone()),
        sessions: spendwall_auth::SessionStore::new(pool.clone(), 86400),
        min_password_len: 12,
        pool: pool.clone(),
        events: spendwall_panel::PanelEventSender::new(),
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            vec![],
            pool.clone(),
            spendwall_alerts::DispatcherConfig::default(),
        )),
        anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
            spendwall_anomaly::AnomalyCfg::from_parts(
                false,
                0.3,
                3.0,
                20,
                std::time::Duration::from_secs(3600),
            ),
        )),
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
    };
    let app = build_router(state);
    let cancel = tokio_util::sync::CancellationToken::new();
    let server = tokio::spawn(serve_uds(
        sock.clone(),
        app,
        Arc::new(std::collections::HashMap::new()),
        cancel.clone(),
    ));
    for _ in 0..50 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let client: hyper_util::client::legacy::Client<UnixConnector, http_body_util::Full<bytes::Bytes>> =
        hyper_util::client::legacy::Client::unix();

    // Missing bearer ⇒ 401
    let url: hyper::Uri = UnixUri::new(&sock, "/v1/users").into();
    let req = hyper::Request::builder()
        .method("GET")
        .uri(url)
        .body(http_body_util::Full::new(bytes::Bytes::new()))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 401);

    // Create a user with a valid bearer token — expect 201 Created.
    let body = r#"{"username":"admin","password":"passwordpassword"}"#;
    let req = hyper::Request::builder()
        .method("POST")
        .uri(UnixUri::new(&sock, "/v1/users"))
        .header("authorization", "Bearer swk_e2e")
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(body)))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 201);

    // Creating the same username a second time must return 409 Conflict.
    let req = hyper::Request::builder()
        .method("POST")
        .uri(UnixUri::new(&sock, "/v1/users"))
        .header("authorization", "Bearer swk_e2e")
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(body)))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 409);

    cancel.cancel();
    let _ = server.await;
}

/// Helper: spin up a UDS server backed by a fresh in-memory DB and return
/// the socket path, client, cancellation token, and server join handle.
async fn make_uds_harness() -> (
    std::path::PathBuf,
    hyper_util::client::legacy::Client<hyperlocal::UnixConnector, http_body_util::Full<bytes::Bytes>>,
    tokio_util::sync::CancellationToken,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    use hyperlocal::UnixClientExt;
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("h.sock");
    let pool = spendwall_audit::open_pool(&dir.path().join("h.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let (stripe_tx, _rx) = tokio::sync::mpsc::channel(64);
    let state = SdkApiState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(handle.sender()),
        bearer: spendwall_auth::new_handle(spendwall_auth::KeyStore::from_tokens(["swk_e2e".to_string()])),
        pricing: spendwall_config::PricingHandle::default(),
        stripe_secret: String::new(),
        stripe_tx,
        fail_open_on_policy_unavailable: true,
        users: spendwall_auth::UserStore::new(pool.clone()),
        sessions: spendwall_auth::SessionStore::new(pool.clone(), 86400),
        min_password_len: 12,
        pool: pool.clone(),
        events: spendwall_panel::PanelEventSender::new(),
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            vec![],
            pool.clone(),
            spendwall_alerts::DispatcherConfig::default(),
        )),
        anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
            spendwall_anomaly::AnomalyCfg::from_parts(
                false,
                0.3,
                3.0,
                20,
                std::time::Duration::from_secs(3600),
            ),
        )),
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
    };
    std::mem::forget(dir); // keep tempdir alive for the lifetime of the test
    let app = build_router(state);
    let cancel = tokio_util::sync::CancellationToken::new();
    let server = tokio::spawn(serve_uds(
        sock.clone(),
        app,
        Arc::new(std::collections::HashMap::new()),
        cancel.clone(),
    ));
    for _ in 0..50 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let client: hyper_util::client::legacy::Client<
        hyperlocal::UnixConnector,
        http_body_util::Full<bytes::Bytes>,
    > = hyper_util::client::legacy::Client::unix();
    (sock, client, cancel, server)
}

/// A too-short password (e.g. "x") must be rejected with 400 Bad Request.
#[tokio::test]
async fn create_user_rejects_short_password_over_uds() {
    use hyperlocal::Uri as UnixUri;
    let (sock, client, cancel, server) = make_uds_harness().await;

    let body = r#"{"username":"alice","password":"x"}"#;
    let req = hyper::Request::builder()
        .method("POST")
        .uri(UnixUri::new(&sock, "/v1/users"))
        .header("authorization", "Bearer swk_e2e")
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(body)))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 400);

    cancel.cancel();
    let _ = server.await;
}

/// Deleting the only remaining user must return 409; with two users, deleting
/// one succeeds with 204.
#[tokio::test]
async fn delete_user_last_user_returns_409_and_second_user_deletion_returns_204() {
    use hyperlocal::Uri as UnixUri;
    let (sock, client, cancel, server) = make_uds_harness().await;

    // Create the first user (long enough password).
    let body_alice = r#"{"username":"alice","password":"longenoughpw1"}"#;
    let req = hyper::Request::builder()
        .method("POST")
        .uri(UnixUri::new(&sock, "/v1/users"))
        .header("authorization", "Bearer swk_e2e")
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(body_alice)))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 201);

    // Deleting the only user must be refused with 409.
    let req = hyper::Request::builder()
        .method("DELETE")
        .uri(UnixUri::new(&sock, "/v1/users/alice"))
        .header("authorization", "Bearer swk_e2e")
        .body(http_body_util::Full::new(bytes::Bytes::new()))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 409);

    // Create a second user.
    let body_bob = r#"{"username":"bob","password":"longenoughpw2"}"#;
    let req = hyper::Request::builder()
        .method("POST")
        .uri(UnixUri::new(&sock, "/v1/users"))
        .header("authorization", "Bearer swk_e2e")
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(body_bob)))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 201);

    // Now deleting one of them must succeed with 204.
    let req = hyper::Request::builder()
        .method("DELETE")
        .uri(UnixUri::new(&sock, "/v1/users/bob"))
        .header("authorization", "Bearer swk_e2e")
        .body(http_body_util::Full::new(bytes::Bytes::new()))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 204);

    cancel.cancel();
    let _ = server.await;
}

/// `set_password` on an existing user returns 204; on a missing user returns
/// 404. Also validates that a too-short new password is rejected with 400.
#[tokio::test]
async fn set_password_returns_204_on_existing_and_404_on_missing() {
    use hyperlocal::Uri as UnixUri;
    let (sock, client, cancel, server) = make_uds_harness().await;

    // Create a user first.
    let create_body = r#"{"username":"charlie","password":"correcthorsebattery"}"#;
    let req = hyper::Request::builder()
        .method("POST")
        .uri(UnixUri::new(&sock, "/v1/users"))
        .header("authorization", "Bearer swk_e2e")
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(create_body)))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 201);

    // set_password with a valid new password → 204.
    let pw_body = r#"{"password":"newlongenoughpw"}"#;
    let req = hyper::Request::builder()
        .method("POST")
        .uri(UnixUri::new(&sock, "/v1/users/charlie/password"))
        .header("authorization", "Bearer swk_e2e")
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(pw_body)))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 204);

    // set_password with a too-short password → 400.
    let short_pw = r#"{"password":"short"}"#;
    let req = hyper::Request::builder()
        .method("POST")
        .uri(UnixUri::new(&sock, "/v1/users/charlie/password"))
        .header("authorization", "Bearer swk_e2e")
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(short_pw)))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 400);

    // set_password on a non-existent user → 404.
    let req = hyper::Request::builder()
        .method("POST")
        .uri(UnixUri::new(&sock, "/v1/users/ghost/password"))
        .header("authorization", "Bearer swk_e2e")
        .header("content-type", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::from(pw_body)))
        .unwrap();
    assert_eq!(client.request(req).await.unwrap().status(), 404);

    cancel.cancel();
    let _ = server.await;
}
