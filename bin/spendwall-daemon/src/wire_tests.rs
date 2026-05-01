use super::wire::*;
use std::time::Duration;
use tempfile::tempdir;

#[tokio::test(flavor = "multi_thread")]
async fn wire_run_starts_and_shuts_down_cleanly() {
    let dir = tempdir().unwrap().keep();
    let result = run_for_test(dir, Duration::from_millis(600)).await;
    assert!(result.is_ok(), "wire::run failed: {result:?}");
}
