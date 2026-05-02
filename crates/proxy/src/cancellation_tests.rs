#![allow(non_snake_case)]
use super::cancellation::{cancel_aware_passthrough, CancelOutcome};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn io_stream<S>(s: S) -> S
where
    S: Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
{
    s
}

#[tokio::test]
async fn cancel_aware_passthrough__kill_switch_aborts_stream_within_150ms() {
    let upstream = io_stream(async_stream::try_stream! {
        for i in 0..50u32 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            yield Bytes::from(format!("chunk {i}\n"));
        }
    });
    let token = CancellationToken::new();
    let (downstream, mut outcome_rx) = cancel_aware_passthrough(upstream, token.clone());
    let token2 = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        token2.cancel();
    });
    let started = std::time::Instant::now();
    let collected = downstream.collect::<Vec<Result<Bytes, std::io::Error>>>().await;
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(150), "cancel should fire within ~70-100ms, got {elapsed:?}");
    assert!(!collected.is_empty() && collected.len() < 50);

    let outcome: CancelOutcome = outcome_rx.recv().await.expect("outcome");
    assert!(matches!(outcome, CancelOutcome::KillSwitched { bytes_seen } if bytes_seen > 0));
}

#[tokio::test]
async fn cancel_aware_passthrough__natural_stream_end_reports_completed() {
    let upstream = io_stream(async_stream::try_stream! {
        yield Bytes::from_static(b"a");
        yield Bytes::from_static(b"b");
    });
    let token = CancellationToken::new();
    let (downstream, mut outcome_rx) = cancel_aware_passthrough(upstream, token);
    let _ = downstream.collect::<Vec<Result<Bytes, std::io::Error>>>().await;
    let outcome: CancelOutcome = outcome_rx.recv().await.expect("outcome");
    assert!(matches!(outcome, CancelOutcome::Completed { bytes_seen } if bytes_seen == 2));
}
