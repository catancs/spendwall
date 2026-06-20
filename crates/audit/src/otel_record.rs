//! OpenTelemetry GenAI metric emission from the audit-writer choke point.
//!
//! This is the OTel sibling of [`crate::metrics_record`]. Both are driven from
//! the same single place — [`crate::writer::AuditWriter`] — so every spend
//! event (proxy or SDK `spend_observe`) is counted exactly once with no
//! per-listener wiring.
//!
//! ## What is emitted (OTel-GenAI semantic conventions — content-free)
//!
//! | Instrument                          | Kind      | Unit   | Attributes                          |
//! |-------------------------------------|-----------|--------|-------------------------------------|
//! | `gen_ai.client.token.usage`         | histogram | `{token}` | `gen_ai.system`, `gen_ai.request.model`, `gen_ai.token.type` |
//! | `gen_ai.client.operation.duration`  | histogram | `s`    | `gen_ai.system`, `gen_ai.request.model` |
//!
//! These names/units follow the OpenTelemetry GenAI metrics semantic
//! conventions. Token usage is split by `gen_ai.token.type` = `input` /
//! `output`. Duration is recorded in **seconds** (the convention's unit), so
//! the stored `duration_ms` is divided by 1000.
//!
//! ## Cardinality / privacy discipline (IMPORTANT)
//!
//! Attributes are restricted to **provider** (`gen_ai.system`), **model**
//! (`gen_ai.request.model`), and the fixed `gen_ai.token.type` enum — all
//! bounded sets. We deliberately NEVER attribute by `agent_id`, `key_id`,
//! `request_id`, peer app/exe, or any tag value (unbounded → metric
//! explosion), and never emit prompt/response content. This matches the
//! Prometheus cardinality contract in [`crate::metrics_record`].
//!
//! ## No-op until a `MeterProvider` is installed
//!
//! [`opentelemetry::global::meter`] returns a meter backed by a **no-op**
//! provider until the daemon installs a real one (see
//! `bin/spendwall-daemon/src/otel_endpoint.rs`, gated on
//! `cfg.observability.otel_endpoint`). In every other context — tests that
//! don't install a provider, the SDK, unit crates — building instruments and
//! recording into them is cheap and silent. This is why it is safe to call
//! unconditionally from the writer.

use std::sync::OnceLock;

use opentelemetry::metrics::{Histogram, Meter};
use opentelemetry::{global, KeyValue};
use spendwall_core::AuditEvent;

/// Instrument bundle, built once and reused. Building instruments is cheap but
/// not free, and the global meter is stable for the process lifetime, so we
/// memoize. Crucially, if these are built *before* a real `MeterProvider` is
/// installed they bind to the no-op provider — but the daemon installs the
/// provider at startup *before* the audit writer is spawned (mirroring the
/// Prometheus `install_recorder` ordering), so first use sees the real meter.
struct Instruments {
    /// `gen_ai.client.token.usage` — histogram of tokens per request, split by
    /// `gen_ai.token.type` (input/output).
    token_usage: Histogram<u64>,
    /// `gen_ai.client.operation.duration` — histogram of request duration in
    /// seconds.
    operation_duration: Histogram<f64>,
}

impl Instruments {
    fn build(meter: &Meter) -> Self {
        let token_usage = meter
            .u64_histogram("gen_ai.client.token.usage")
            .with_unit("{token}")
            .with_description("Number of tokens used per GenAI request, by token type.")
            .build();
        let operation_duration = meter
            .f64_histogram("gen_ai.client.operation.duration")
            .with_unit("s")
            .with_description("Duration of GenAI client operations.")
            .build();
        Self { token_usage, operation_duration }
    }
}

fn instruments() -> &'static Instruments {
    static INSTRUMENTS: OnceLock<Instruments> = OnceLock::new();
    INSTRUMENTS.get_or_init(|| {
        // A stable instrumentation scope name for these metrics.
        let meter = global::meter("spendwall.audit");
        Instruments::build(&meter)
    })
}

/// Emit OTel-GenAI metrics for a single spend event.
///
/// Called from the audit writer's flush loop for every event, right next to
/// [`crate::metrics_record::record_event`]. All values are token tallies /
/// latency — never request or response bytes. A `None` model is bucketed under
/// the literal `"unknown"` so the `gen_ai.request.model` attribute is always
/// present.
pub fn record_event(ev: &AuditEvent) {
    let provider = ev.spend.provider.clone();
    let model = ev.spend.model.clone().unwrap_or_else(|| "unknown".to_string());

    // Base bounded attribute set shared by every emission for this event.
    let base = [KeyValue::new("gen_ai.system", provider), KeyValue::new("gen_ai.request.model", model)];

    let inst = instruments();

    // Token usage, split by token type. Negative/garbage values are skipped
    // (counts/histograms must never see a negative token tally).
    if let Some(t) = ev.spend.input_tokens {
        if t > 0 {
            let attrs = [base[0].clone(), base[1].clone(), KeyValue::new("gen_ai.token.type", "input")];
            inst.token_usage.record(t as u64, &attrs);
        }
    }
    if let Some(t) = ev.spend.output_tokens {
        if t > 0 {
            let attrs = [base[0].clone(), base[1].clone(), KeyValue::new("gen_ai.token.type", "output")];
            inst.token_usage.record(t as u64, &attrs);
        }
    }

    // Operation duration. The convention's unit is seconds, so convert from
    // the stored milliseconds. Negative durations are skipped.
    if let Some(d) = ev.duration_ms {
        if d >= 0 {
            inst.operation_duration.record(d as f64 / 1000.0, &base);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer_tests::sample_event;

    /// Recording with NO `MeterProvider` installed must be a harmless no-op:
    /// `global::meter` returns a no-op meter, building instruments and
    /// recording into them does nothing and — critically — never panics. This
    /// is the safety guarantee that lets the writer call `record_event`
    /// unconditionally regardless of whether OTel export is configured.
    ///
    /// Note: this asserts the *recording path* is panic-free. It deliberately
    /// does NOT install a global provider, because the global provider slot is
    /// process-wide and installing one here would leak into / race other tests
    /// in the same binary (the same reason `metrics_record` tests use a local
    /// recorder). Export-path coverage lives with `init_otel` in the daemon.
    #[test]
    fn record_with_no_provider_is_noop_and_does_not_panic() {
        let mut e1 = sample_event("a1", 5); // provider=openai, model=gpt-4
        record_event(&e1);

        // Missing model must not panic (buckets under "unknown" internally).
        e1.spend.model = None;
        record_event(&e1);

        // Zero/negative tallies are skipped, not recorded — must not panic.
        let mut e2 = sample_event("a2", 0);
        e2.spend.input_tokens = Some(0);
        e2.spend.output_tokens = Some(-3);
        e2.duration_ms = Some(-1);
        record_event(&e2);
    }
}
