use super::wire::*;
use std::time::Duration;
use tempfile::tempdir;

/// Helper: write a minimal `auth.toml` with one swk_ token in `dir`. The
/// daemon now fails-fast if this file is missing or empty, so every wire
/// test that exercises full startup must seed it.
fn seed_auth_toml(dir: &std::path::Path) {
    let token = crate::auth_init::fresh_bearer_token();
    let body = crate::auth_init::default_auth_toml(&token);
    crate::auth_init::write_with_mode(&dir.join("auth.toml"), &body, 0o600).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn wire_run_starts_and_shuts_down_cleanly() {
    let dir = tempdir().unwrap().keep();
    seed_auth_toml(&dir);
    let result = run_for_test(dir.clone(), Duration::from_millis(600)).await;
    assert!(result.is_ok(), "wire::run failed: {result:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn wire_run_brings_up_proxy_and_uds_listeners() {
    // Sanity check that the additional listeners (proxy + UDS) don't break
    // the existing shutdown order. We can't easily probe the proxy port from
    // here (it's randomised to 0), but if either listener failed to bind or
    // shutdown was wedged, run_for_test would either error or block past the
    // deadline.
    let dir = tempdir().unwrap().keep();
    seed_auth_toml(&dir);
    let started = std::time::Instant::now();
    let result = run_for_test(dir.clone(), Duration::from_millis(600)).await;
    assert!(result.is_ok(), "wire::run failed: {result:?}");
    let elapsed = started.elapsed();
    // Generous margin: a genuine shutdown wedge hangs until the harness
    // timeout, while a healthy run finishes in ~1s even on a loaded machine
    // (3s proved flaky during full-workspace runs on busy hosts).
    assert!(elapsed < Duration::from_secs(10), "wire::run took {elapsed:?} — shutdown likely wedged");
    // After teardown the UDS should be cleaned up by serve_uds.
    assert!(!dir.join("spendwall.sock").exists(), "UDS socket not cleaned up on shutdown");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn wire_run_fails_fast_when_auth_toml_missing() {
    // Missing auth.toml → daemon must refuse to start (otherwise the UDS
    // would be unauthenticated and any local process could spend).
    let dir = tempdir().unwrap().keep();
    let result = run_for_test(dir.clone(), Duration::from_millis(600)).await;
    assert!(result.is_err(), "expected error when auth.toml is missing");
    let err = format!("{:?}", result.unwrap_err());
    assert!(
        err.contains("auth.toml") || err.contains("bearer"),
        "error must mention auth.toml or bearer: {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
