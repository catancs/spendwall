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
    let state = SdkApiState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(handle.sender()),
        bearer: BearerStore::from_iter(["swk_test".to_string()]),
    };
    let app = build_router(state);
    let cancel = tokio_util::sync::CancellationToken::new();
    let server = tokio::spawn(serve_uds(sock.clone(), app, cancel.clone()));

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
