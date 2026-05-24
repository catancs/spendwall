use super::auth::BearerStore;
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
        bearer: BearerStore::from_iter(["swk_test".to_string()]),
        pricing: spendwall_config::PricingHandle::default(),
        stripe_secret: String::new(),
        stripe_tx,
        fail_open_on_policy_unavailable: true,
        users: spendwall_auth::UserStore::new(pool.clone()),
        sessions: spendwall_auth::SessionStore::new(pool.clone(), 86400),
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
        bearer: BearerStore::from_iter(["swk_e2e".to_string()]),
        pricing: spendwall_config::PricingHandle::default(),
        stripe_secret: String::new(),
        stripe_tx,
        fail_open_on_policy_unavailable: true,
        users: spendwall_auth::UserStore::new(pool.clone()),
        sessions: spendwall_auth::SessionStore::new(pool.clone(), 86400),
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
        bearer: BearerStore::from_iter(["swk_e2e".to_string()]),
        pricing: spendwall_config::PricingHandle::default(),
        stripe_secret: String::new(),
        stripe_tx,
        fail_open_on_policy_unavailable: true,
        users: spendwall_auth::UserStore::new(pool.clone()),
        sessions: spendwall_auth::SessionStore::new(pool.clone(), 86400),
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
