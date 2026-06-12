//! Background task that periodically clears stale pending approvals
//! (Plan-2 Phase 4 Task 25).
//!
//! Wired by `wire.rs` with a 30-second tick and the same shutdown token
//! the rest of the daemon uses. The loop is a `tokio::select!` over the
//! tick and `cancel.cancelled()` so shutdown is prompt.

use spendwall_audit::approvals::{expire_granted, expire_stale};
use sqlx::SqlitePool;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub async fn expirer_loop(pool: SqlitePool, interval: Duration, cancel: CancellationToken) {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(interval) => {
                match expire_stale(&pool).await {
                    Ok(n) if n > 0 => tracing::info!("expirer: timed out {n} stale pending approvals"),
                    Ok(_) => {}
                    Err(e) => tracing::warn!("expirer: {e}"),
                }
                match expire_granted(&pool).await {
                    Ok(n) if n > 0 => tracing::info!("expirer: expired {n} unconsumed grants"),
                    Ok(_) => {}
                    Err(e) => tracing::warn!("expirer: {e}"),
                }
            }
        }
    }
}
