//! OpenTelemetry GenAI metric export for the daemon (best-effort).
//!
//! This is the OTel sibling of [`crate::metrics_endpoint`]. Where the
//! Prometheus path installs a global *recorder* and serves a pull endpoint,
//! the OTel path installs a global [`MeterProvider`] that *pushes* metrics to
//! an OTLP endpoint on a periodic interval.
//!
//! ## Recording vs export (mirrors the Prometheus split)
//!
//! The recording side lives in `spendwall-audit`
//! (`otel_record` / `record_event`) — the single choke point every spend event
//! flows through. Its `opentelemetry::global::meter(...)` instruments are silent
//! no-ops until [`init_otel`] installs a real provider here. So OTel is "record
//! always, export conditionally": recording is unconditional and free, export
//! happens only when `observability.otel_endpoint` is set.
//!
//! ## What is exported
//!
//! Content-free OTel-GenAI metric conventions only (`gen_ai.client.token.usage`,
//! `gen_ai.client.operation.duration`), attributed by provider/model only. See
//! `spendwall_audit::otel_record` for the cardinality/privacy contract.
//!
//! ## Transport
//!
//! OTLP over HTTP/protobuf (`http-proto` + non-blocking `reqwest-client`). This
//! is the lightest transport on dependencies — no tonic/grpc — and fits the
//! daemon's tokio runtime. The configured endpoint should be the full metrics
//! URL, e.g. `http://localhost:4318/v1/metrics` for a local OTel Collector.

use anyhow::{Context, Result};
use opentelemetry::global;
use opentelemetry_otlp::{MetricExporter, Protocol, WithExportConfig};
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::Resource;

/// Install the global OTel `MeterProvider` with an OTLP HTTP/protobuf metrics
/// exporter pushing to `endpoint`, and return the provider as a guard.
///
/// Call once at startup, BEFORE the audit writer is spawned (the audit writer's
/// `otel_record` instruments bind to whatever provider is current on first use),
/// mirroring `metrics_endpoint::install_recorder`'s ordering.
///
/// The returned [`SdkMeterProvider`] MUST be kept alive for the lifetime of the
/// daemon: dropping it shuts the provider down and stops export. The caller
/// should hold it (e.g. in a `let _otel = ...;` binding that lives until
/// shutdown) and may call `.shutdown()` on it during graceful shutdown to force
/// a final export.
///
/// Returns `Err` if the OTLP exporter cannot be constructed (e.g. a malformed
/// endpoint URL). Callers treat this as non-fatal — a daemon should keep running
/// without OTel export — by logging the error and continuing.
pub fn init_otel(endpoint: &str) -> Result<SdkMeterProvider> {
    // OTLP metrics exporter over HTTP/protobuf to the configured endpoint.
    // `with_endpoint` takes the full URL as-is (it is the signal-specific
    // endpoint, so no `/v1/metrics` path is appended for us — the operator
    // supplies the complete URL).
    let exporter = MetricExporter::builder()
        .with_http()
        .with_protocol(Protocol::HttpBinary)
        .with_endpoint(endpoint)
        .build()
        .context("build OTLP metrics exporter")?;

    // Periodic push reader (default 60s interval, overridable via
    // OTEL_METRIC_EXPORT_INTERVAL) + a minimal resource identifying the daemon.
    let provider = SdkMeterProvider::builder()
        .with_periodic_exporter(exporter)
        .with_resource(Resource::builder().with_service_name("spendwall").build())
        .build();

    // Install as the process-global provider so `spendwall_audit::otel_record`'s
    // `global::meter(...)` instruments record into it.
    global::set_meter_provider(provider.clone());

    Ok(provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `init_otel` builds the exporter + provider without contacting the
    /// endpoint (export is lazy/periodic), so a syntactically valid endpoint
    /// succeeds even when nothing is listening. We then shut the provider down
    /// to avoid leaking the global provider / a background export thread into
    /// other tests in this binary.
    #[test]
    fn init_otel_builds_provider_for_valid_endpoint() {
        let provider =
            init_otel("http://127.0.0.1:4318/v1/metrics").expect("valid endpoint should build a provider");
        // Best-effort shutdown; errors here are not the unit under test.
        let _ = provider.shutdown();
    }

    /// A malformed endpoint must surface as an `Err` (so the caller can log and
    /// continue without OTel) rather than panic.
    #[test]
    fn init_otel_errors_on_malformed_endpoint() {
        let res = init_otel("ht!tp://: not a url");
        assert!(res.is_err(), "malformed endpoint should return Err, got Ok");
    }
}
