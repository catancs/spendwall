use super::shutdown::*;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_cancels_after_signal() {
    let token = ShutdownToken::new();
    let t2 = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        t2.trigger();
    });
    let cancelled = tokio::time::timeout(Duration::from_secs(1), token.wait_cancelled()).await;
    assert!(cancelled.is_ok());
}
