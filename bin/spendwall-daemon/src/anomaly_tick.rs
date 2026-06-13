//! Background loop that drives the spend-anomaly detector's periodic recompute
//! and daily-spend detection. Mirrors `expirer.rs`: a `tokio::select!` over the
//! interval and the shared cancellation token.

use std::sync::Arc;
use std::time::Duration;

use sqlx::SqlitePool;
use tokio_util::sync::CancellationToken;

use spendwall_alerts::AlertDispatcher;
use spendwall_anomaly::tick::{run_tick, TickMemory};
use spendwall_anomaly::AnomalyDetector;
use spendwall_panel::PanelEventSender;

#[allow(clippy::too_many_arguments)]
pub async fn anomaly_loop(
    pool: SqlitePool,
    detector: Arc<AnomalyDetector>,
    alerts: Arc<AlertDispatcher>,
    events: PanelEventSender,
    interval: Duration,
    cancel: CancellationToken,
) {
    let mut mem = TickMemory::default();
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(interval) => {
                match run_tick(&pool, &detector, &alerts, &events, &mut mem, chrono::Utc::now()).await {
                    Ok(r) if r.detections > 0 =>
                        tracing::info!("anomaly tick: {} detection(s), {} baseline(s) updated",
                            r.detections, r.event_baselines_updated),
                    Ok(_) => {}
                    Err(e) => tracing::warn!("anomaly tick: {e}"),
                }
            }
        }
    }
}
