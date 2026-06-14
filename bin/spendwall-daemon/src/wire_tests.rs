use super::wire::*;
use std::time::Duration;
use tempfile::tempdir;

/// Helper: write a minimal `auth.toml` with one swk_ token in `dir`. The
/// daemon self-inits a bearer when this file is missing, but tests that want a
/// known, pre-provisioned token seed it explicitly.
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
async fn wire_run_self_inits_bearer_when_auth_toml_missing() {
    // Missing auth.toml → daemon self-inits: it boots cleanly and generates a
    // fresh bearer (the UDS still requires one — we auto-provision a 0600 file
    // rather than refuse to start, so SDK auto-spawn works on a fresh machine).
    let dir = tempdir().unwrap().keep();
    let auth_path = dir.join("auth.toml");
    assert!(!auth_path.exists(), "precondition: auth.toml must be absent");

    let result = run_for_test(dir.clone(), Duration::from_millis(600)).await;
    assert!(result.is_ok(), "daemon should self-init and start: {result:?}");

    // auth.toml was created and now carries a generated swk_ bearer.
    assert!(auth_path.exists(), "auth.toml should have been created");
    let body = std::fs::read_to_string(&auth_path).unwrap();
    assert!(body.contains("[bearer]"), "auth.toml should gain a [bearer] section: {body}");
    assert!(body.contains("swk_"), "auth.toml should contain a generated swk_ bearer: {body}");
    let _ = std::fs::remove_dir_all(&dir);
}
