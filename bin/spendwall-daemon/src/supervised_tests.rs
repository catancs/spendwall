use super::supervised::*;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn supervised_restarts_panicked_task() {
    let counter = Arc::new(AtomicU32::new(0));
    let c2 = counter.clone();
    let _h = spawn_supervised("panicker".into(), 10, move || {
        let counter = c2.clone();
        async move {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            if n < 3 {
                panic!("nope");
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let n = counter.load(Ordering::SeqCst);
    assert!(n >= 4, "expected >= 4 restarts, got {n}");
}
