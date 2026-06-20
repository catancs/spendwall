#![allow(non_snake_case)]
use super::cancellation::{cancel_aware_passthrough, cancel_aware_passthrough_with_ttft, CancelOutcome};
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

#[tokio::test]
async fn ttft_fires_only_after_first_byte_arrives() {
    // First chunk is delayed ~40ms; TTFT (measured from `started`) must be at
    // least that delay and clearly bounded — it reflects first-byte arrival,
    // not stream completion.
    let upstream = io_stream(async_stream::try_stream! {
        tokio::time::sleep(Duration::from_millis(40)).await;
        yield Bytes::from_static(b"first");
        tokio::time::sleep(Duration::from_millis(40)).await;
        yield Bytes::from_static(b"second");
    });
    let token = CancellationToken::new();
    let started = std::time::Instant::now();
    let (downstream, mut outcome_rx, ttft_rx) = cancel_aware_passthrough_with_ttft(upstream, token);
    let _ = downstream.collect::<Vec<Result<Bytes, std::io::Error>>>().await;
    let first = ttft_rx.await.expect("ttft should fire once a byte streamed");
    let ttft = first.saturating_duration_since(started);
    assert!(ttft >= Duration::from_millis(30), "ttft {ttft:?} should be >= first-chunk delay");
    assert!(ttft < Duration::from_millis(70), "ttft {ttft:?} should be first-byte, not stream-end");
    let outcome: CancelOutcome = outcome_rx.recv().await.expect("outcome");
    assert!(matches!(outcome, CancelOutcome::Completed { .. }));
}

#[tokio::test]
async fn ttft_receiver_errors_when_no_bytes_streamed() {
    // Empty stream → no first byte → ttft sender dropped → recv resolves to Err.
    let upstream = io_stream(async_stream::try_stream! {
        // yield nothing
        if false { yield Bytes::new(); }
    });
    let token = CancellationToken::new();
    let (downstream, _outcome_rx, ttft_rx) = cancel_aware_passthrough_with_ttft(upstream, token);
    let _ = downstream.collect::<Vec<Result<Bytes, std::io::Error>>>().await;
    assert!(ttft_rx.await.is_err(), "ttft must be None (Err) when no byte ever streamed");
}
