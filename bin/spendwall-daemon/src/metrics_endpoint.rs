//! Prometheus `/metrics` exporter for the daemon.
//!
//! Two responsibilities, split into two functions so wiring is explicit:
//!
//! 1. [`install_recorder`] — installs the process-wide Prometheus recorder.
//!    MUST be called **once, early at startup, BEFORE any metric is recorded**
//!    (i.e. before the audit writer is spawned). The recording side lives in
//!    `spendwall-audit` (`record_metrics` / `metrics_record`), which is the
//!    single choke point every spend event flows through; its `metrics!` macros
//!    are silent no-ops until this recorder is installed.
//!
//! 2. [`serve`] — a tiny axum server exposing `GET /metrics` that renders the
//!    current registry as the Prometheus text exposition format. Spawn this
//!    only when `cfg.listeners.metrics.enabled` is true.
//!
//! ## Content & cardinality
//!
//! Exposes content-free operational metrics only (counts/tokens/cost/latency) —
//! never prompt/response bytes. Labels are bounded to provider/model/outcome;
//! see `spendwall_audit::metrics_record` for the cardinality contract.
//!
//! ## Security
//!
//! A Prometheus scrape endpoint cannot authenticate the scraper. The config
//! default binds loopback; the wiring (wire.rs) should warn when the bind is
//! non-loopback, mirroring the `mcp_http` warning, because a non-loopback bind
//! publishes operational metrics to anyone who can reach the port.

use anyhow::{Context, Result};
use axum::{extract::State, routing::get, Router};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use std::net::SocketAddr;

/// Install the global Prometheus recorder and return its render handle.
///
/// Call exactly once, at startup, BEFORE spawning the audit writer (which is
/// where metrics are recorded). The returned [`PrometheusHandle`] is cheap to
/// clone and is what [`serve`] renders from. Recording done before this call
/// (or if this is never called) is a silent no-op — the `metrics` facade
/// discards emissions when no recorder is installed.
///
/// Returns `Err` if a global recorder was already installed (e.g. a second
/// call in the same process). Callers that may run more than once in a process
/// — tests, restart-without-fork paths — should treat that error as benign,
/// the same way `runtime::build_subscriber`'s `SetGlobalDefaultError` is.
pub fn install_recorder() -> Result<PrometheusHandle> {
    PrometheusBuilder::new()
        .install_recorder()
        .context("install global Prometheus recorder (already installed?)")
}

/// Serve `GET /metrics` on `bind`, rendering the registry from `handle`.
///
/// Runs until the process exits or the bound listener errors. Intended to be
/// spawned on a background task, gated behind `cfg.listeners.metrics.enabled`.
/// Any path other than `/metrics` returns 404 (axum default).
pub async fn serve(bind: SocketAddr, handle: PrometheusHandle) -> Result<()> {
    let app = Router::new().route("/metrics", get(render)).with_state(handle);
    let listener =
        tokio::net::TcpListener::bind(bind).await.with_context(|| format!("bind metrics listener {bind}"))?;
    axum::serve(listener, app).await.context("metrics server")?;
    Ok(())
}

/// Handler: render the current Prometheus registry as the text exposition
/// format. `render()` is cheap and lock-light; rendering on each scrape is the
/// idiomatic pull-model pattern for this exporter.
async fn render(State(handle): State<PrometheusHandle>) -> String {
    handle.render()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_handler_is_constructible() {
        // We cannot install a second global recorder per process safely in a
        // shared test binary, so installing-and-rendering is covered by the
        // local-recorder test in `spendwall_audit::metrics_record`. Here we
        // only assert the serve router type-checks and a handle renders. Build
        // a *local* recorder's handle to exercise `render()` without touching
        // the global slot.
        let recorder = PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        // Empty registry renders to an empty (or comment-only) string; the
        // point is that the handle type and render() call compile and run.
        let _out = handle.render();
        // Ensure the router builder accepts the handle as state.
        let _app: Router = Router::new().route("/metrics", get(render)).with_state(handle);
    }
}
