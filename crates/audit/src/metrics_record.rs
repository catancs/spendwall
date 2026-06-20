//! Content-free operational metrics emitted from the audit-writer choke point.
//!
//! Every spend event — whether it arrived over the proxy or via the SDK
//! `spend_observe` path — flows through [`crate::writer::AuditWriter`] before it
//! is persisted. That makes the writer the single place to emit Prometheus
//! metrics with no double-counting and no per-listener wiring.
//!
//! ## What is emitted (operational only — NO prompt/response content)
//!
//! | Metric                            | Type      | Labels                    |
//! |-----------------------------------|-----------|---------------------------|
//! | `spendwall_requests_total`        | counter   | provider, model, outcome  |
//! | `spendwall_input_tokens_total`    | counter   | provider, model           |
//! | `spendwall_output_tokens_total`   | counter   | provider, model           |
//! | `spendwall_cost_cents_total`      | counter   | provider, model           |
//! | `spendwall_request_duration_ms`   | histogram | provider, model           |
//! | `spendwall_ttft_ms`               | histogram | provider, model           |
//!
//! ## Cardinality discipline (IMPORTANT)
//!
//! Labels are restricted to **provider**, **model**, and **outcome** — all
//! bounded sets (a handful of providers, a few dozen models, 11 outcome
//! variants). The metric cardinality is therefore the product of those bounded
//! sets and stays small.
//!
//! We deliberately NEVER label by `agent_id`, `key_id`, `request_id`, peer
//! app/exe, or any tag value. Those are unbounded (one new agent / key / app /
//! tag value = one new time series) and would cause Prometheus metric explosion
//! — high memory in the daemon, slow scrapes, and an unusable TSDB. Per-agent /
//! per-key spend is already queryable from the audit DB via the panel; that is
//! the right surface for unbounded dimensions, not Prometheus.
//!
//! ## No-op until a recorder is installed
//!
//! The `metrics` macros are no-ops until a global recorder is installed (the
//! daemon does this once at startup via `metrics_endpoint::install_recorder`).
//! In every other context — tests that don't install a recorder, the SDK, unit
//! crates — recording is essentially free and silent. This is why it is safe to
//! call unconditionally from the writer.

use spendwall_core::{AuditEvent, Outcome};

/// Stable, bounded string label for an [`Outcome`]. We hand-roll this rather
/// than reuse the serde `rename_all` representation so the label set is an
/// explicit, greppable contract that is decoupled from the on-the-wire JSON
/// form. Every variant maps to exactly one of these 11 values, so the
/// `outcome` label dimension is bounded.
fn outcome_label(o: Outcome) -> &'static str {
    match o {
        Outcome::Success => "success",
        Outcome::ClientCancelled => "client_cancelled",
        Outcome::UpstreamError => "upstream_error",
        Outcome::UpstreamUnreachable => "upstream_unreachable",
        Outcome::KillSwitched => "kill_switched",
        Outcome::PolicyCheckSkipped => "policy_check_skipped",
        Outcome::PolicyUnavailable => "policy_unavailable",
        Outcome::CapBlocked => "cap_blocked",
        Outcome::ApprovalGranted => "approval_granted",
        Outcome::ApprovalDenied => "approval_denied",
        Outcome::ApprovalTimeout => "approval_timeout",
    }
}

/// Emit content-free operational metrics for a single spend event.
///
/// Called from the audit writer's flush loop for every event. All values are
/// counts / token tallies / cost / latency — never request or response bytes.
/// A `None` model is bucketed under the literal `"unknown"` so the `model`
/// label is always present (keeps the label set rectangular for Prometheus).
pub fn record_event(ev: &AuditEvent) {
    let provider = ev.spend.provider.clone();
    let model = ev.spend.model.clone().unwrap_or_else(|| "unknown".to_string());
    let outcome = outcome_label(ev.outcome);

    // Request count, split by terminal outcome.
    metrics::counter!(
        "spendwall_requests_total",
        "provider" => provider.clone(),
        "model" => model.clone(),
        "outcome" => outcome,
    )
    .increment(1);

    // Token tallies. Negative/garbage values are clamped to 0 — counters are
    // monotonic and must never be fed a negative delta.
    if let Some(t) = ev.spend.input_tokens {
        if t > 0 {
            metrics::counter!(
                "spendwall_input_tokens_total",
                "provider" => provider.clone(),
                "model" => model.clone(),
            )
            .increment(t as u64);
        }
    }
    if let Some(t) = ev.spend.output_tokens {
        if t > 0 {
            metrics::counter!(
                "spendwall_output_tokens_total",
                "provider" => provider.clone(),
                "model" => model.clone(),
            )
            .increment(t as u64);
        }
    }

    // Cost: prefer reconciled `actual_cost_cents` when present (the truth after
    // provider reconciliation), else the estimate the firewall enforced on.
    let cost = ev.spend.actual_cost_cents.unwrap_or(ev.spend.estimated_cost_cents);
    if cost > 0 {
        metrics::counter!(
            "spendwall_cost_cents_total",
            "provider" => provider.clone(),
            "model" => model.clone(),
        )
        .increment(cost as u64);
    }

    // Latency histograms. Recorded in milliseconds (matches the stored unit).
    if let Some(d) = ev.duration_ms {
        if d >= 0 {
            metrics::histogram!(
                "spendwall_request_duration_ms",
                "provider" => provider.clone(),
                "model" => model.clone(),
            )
            .record(d as f64);
        }
    }
    if let Some(t) = ev.spend.ttft_ms {
        if t >= 0 {
            metrics::histogram!(
                "spendwall_ttft_ms",
                "provider" => provider.clone(),
                "model" => model.clone(),
            )
            .record(t as f64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer_tests::sample_event;
    use metrics_exporter_prometheus::PrometheusBuilder;
    use spendwall_core::Outcome;

    /// Record a couple of events against a *local* (non-global) Prometheus
    /// recorder and assert the rendered text exposition contains the expected
    /// metric names and a known label. A local recorder avoids installing a
    /// process-wide recorder that would race other tests in the suite.
    #[test]
    fn render_contains_metric_names_and_labels() {
        let recorder = PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();

        metrics::with_local_recorder(&recorder, || {
            let mut e1 = sample_event("a1", 5); // provider=openai, model=gpt-4
            e1.outcome = Outcome::Success;
            record_event(&e1);

            let mut e2 = sample_event("a2", 7);
            e2.outcome = Outcome::CapBlocked;
            record_event(&e2);
        });

        let out = handle.render();

        // Metric names present.
        assert!(out.contains("spendwall_requests_total"), "missing requests_total:\n{out}");
        assert!(out.contains("spendwall_input_tokens_total"), "missing input_tokens_total:\n{out}");
        assert!(out.contains("spendwall_output_tokens_total"), "missing output_tokens_total:\n{out}");
        assert!(out.contains("spendwall_cost_cents_total"), "missing cost_cents_total:\n{out}");
        assert!(out.contains("spendwall_request_duration_ms"), "missing request_duration_ms:\n{out}");
        assert!(out.contains("spendwall_ttft_ms"), "missing ttft_ms:\n{out}");

        // Known bounded labels present (provider/model/outcome).
        assert!(out.contains("provider=\"openai\""), "missing provider label:\n{out}");
        assert!(out.contains("model=\"gpt-4\""), "missing model label:\n{out}");
        assert!(out.contains("outcome=\"success\""), "missing success outcome:\n{out}");
        assert!(out.contains("outcome=\"cap_blocked\""), "missing cap_blocked outcome:\n{out}");

        // Cardinality guard: we must NEVER leak unbounded dimensions as labels.
        assert!(!out.contains("agent_id="), "agent_id must not be a label:\n{out}");
        assert!(!out.contains("key_id="), "key_id must not be a label:\n{out}");
        assert!(!out.contains("request_id="), "request_id must not be a label:\n{out}");
    }

    #[test]
    fn missing_model_buckets_under_unknown() {
        let recorder = PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();

        metrics::with_local_recorder(&recorder, || {
            let mut e = sample_event("a1", 3);
            e.spend.model = None;
            record_event(&e);
        });

        let out = handle.render();
        assert!(out.contains("model=\"unknown\""), "None model should bucket under 'unknown':\n{out}");
    }
}
