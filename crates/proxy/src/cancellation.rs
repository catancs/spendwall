use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    Completed { bytes_seen: usize },
    KillSwitched { bytes_seen: usize },
    ClientDropped { bytes_seen: usize },
}

pub fn cancel_aware_passthrough<S, E>(
    upstream: S,
    kill_token: CancellationToken,
) -> (impl Stream<Item = Result<Bytes, E>> + Send + 'static, mpsc::Receiver<CancelOutcome>)
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: Send + Sync + 'static,
{
    let (outcome_tx, outcome_rx) = mpsc::channel(1);
    let outcome_tx_drop = outcome_tx.clone();
    let bytes_seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let bytes_seen_drop = bytes_seen.clone();

    let stream = async_stream::stream! {
        let mut s = std::pin::pin!(upstream);
        loop {
            tokio::select! {
                biased;
                _ = kill_token.cancelled() => {
                    let _ = outcome_tx
                        .send(CancelOutcome::KillSwitched {
                            bytes_seen: bytes_seen.load(std::sync::atomic::Ordering::Relaxed)
                        })
                        .await;
                    return;
                }
                next = s.next() => {
                    match next {
                        Some(Ok(b)) => {
                            bytes_seen.fetch_add(b.len(), std::sync::atomic::Ordering::Relaxed);
                            yield Ok(b);
                        }
                        Some(Err(e)) => {
                            yield Err(e);
                            return;
                        }
                        None => {
                            let _ = outcome_tx
                                .send(CancelOutcome::Completed {
                                    bytes_seen: bytes_seen.load(std::sync::atomic::Ordering::Relaxed)
                                })
                                .await;
                            return;
                        }
                    }
                }
            }
        }
    };

    // Wrap in another layer so axum dropping the body fires `ClientDropped`.
    let with_drop_guard = DropGuard {
        inner: Box::pin(stream),
        on_drop: Some(move || {
            let bytes = bytes_seen_drop.load(std::sync::atomic::Ordering::Relaxed);
            // try_send because we may already have sent Completed/KillSwitched.
            let _ = outcome_tx_drop.try_send(CancelOutcome::ClientDropped { bytes_seen: bytes });
        }),
    };

    (with_drop_guard, outcome_rx)
}

#[pin_project::pin_project(PinnedDrop)]
struct DropGuard<S, F: FnOnce()> {
    #[pin]
    inner: std::pin::Pin<Box<S>>,
    on_drop: Option<F>,
}

impl<S: Stream<Item = T>, T, F: FnOnce()> Stream for DropGuard<S, F> {
    type Item = T;
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.project().inner.as_mut().poll_next(cx)
    }
}

#[pin_project::pinned_drop]
impl<S, F: FnOnce()> PinnedDrop for DropGuard<S, F> {
    fn drop(self: std::pin::Pin<&mut Self>) {
        let this = self.project();
        if let Some(f) = this.on_drop.take() {
            f()
        }
    }
}
