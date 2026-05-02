use crate::streaming::AnthropicUsage;
use spendwall_audit::AuditEventTx;
use spendwall_config::schema::PricingTable;
use spendwall_core::{
    ids::{AgentId, CapId, RequestId},
    AuditEvent, Outcome, Source, SpendEvent,
};
use spendwall_panel::PanelEventSender;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

fn elapsed_ms(d: Duration) -> Option<i64> {
    Some(i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn emit_blocked_audit(
    audit_tx: &AuditEventTx,
    agent_id: &AgentId,
    provider: &str,
    model: Option<String>,
    cap_id: CapId,
    estimated_cents: i64,
    tags: HashMap<String, String>,
    elapsed: Duration,
) {
    let ev = AuditEvent {
        spend: SpendEvent {
            request_id: RequestId::new(),
            ts: chrono::Utc::now(),
            agent_id: agent_id.clone(),
            provider: provider.to_string(),
            model,
            source: Source::Proxy,
            input_tokens: None,
            output_tokens: None,
            estimated_cost_cents: estimated_cents,
            actual_cost_cents: None,
            tags,
        },
        decision_str: "blocked".into(),
        binding_caps: vec![cap_id],
        upstream_status: None,
        duration_ms: elapsed_ms(elapsed),
        outcome: Outcome::CapBlocked,
    };
    if audit_tx.try_send(ev).is_err() {
        tracing::warn!("audit channel full; cap_blocked row dropped");
    }
}

pub(crate) async fn emit_unreachable_audit(
    audit_tx: &AuditEventTx,
    agent_id: &AgentId,
    provider: &str,
    model: Option<String>,
    estimated_cents: i64,
    tags: HashMap<String, String>,
    elapsed: Duration,
) {
    let ev = AuditEvent {
        spend: SpendEvent {
            request_id: RequestId::new(),
            ts: chrono::Utc::now(),
            agent_id: agent_id.clone(),
            provider: provider.to_string(),
            model,
            source: Source::Proxy,
            input_tokens: None,
            output_tokens: None,
            estimated_cost_cents: estimated_cents,
            actual_cost_cents: None,
            tags,
        },
        decision_str: "allowed".into(),
        binding_caps: Vec::new(),
        upstream_status: None,
        duration_ms: elapsed_ms(elapsed),
        outcome: Outcome::UpstreamUnreachable,
    };
    if audit_tx.try_send(ev).is_err() {
        tracing::warn!("audit channel full; upstream_unreachable row dropped");
    }
}

/// Emit the post-stream audit row for an Anthropic SSE-streaming request.
///
/// Mirrors the buffered branch in `anthropic::serve` so streaming and
/// buffered requests are observably equivalent in the audit log: outcome
/// follows status alone (Success on 2xx, UpstreamError on non-2xx) and
/// the per-call `request_id`, `decision_str`, and `binding_caps` are
/// reused from `serve`. `usage = None` after a 2xx (parser timeout or
/// stream aborted before `message_delta`) leaves `actual_cost_cents`
/// equal to the buffered-with-empty-usage shape: `Some(0)` when the
/// pricing table has an entry for this model, `None` otherwise.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn emit_streaming_audit(
    audit_tx: &AuditEventTx,
    events: &PanelEventSender,
    agent_id: &AgentId,
    request_id: RequestId,
    provider: &str,
    model: &str,
    tags: HashMap<String, String>,
    pricing: Arc<PricingTable>,
    default_decision_str: String,
    binding_caps: Vec<CapId>,
    approval_audit_override: Option<(&'static str, Outcome)>,
    started: std::time::Instant,
    estimated_cents: i64,
    usage: Option<AnthropicUsage>,
    upstream_status: http::StatusCode,
) {
    let success = upstream_status.is_success();
    let (input_tok, output_tok) = match usage {
        Some(u) => (Some(u.input_tokens), Some(u.output_tokens)),
        None => (None, None),
    };
    let actual_cents = if success {
        pricing.lookup(provider, model).map(|p| {
            p.estimate_cents(input_tok.unwrap_or(0), output_tok.unwrap_or(0))
        })
    } else {
        None
    };

    let (decision_str, outcome) = match (success, approval_audit_override) {
        (true, Some((d, o))) => (d.to_string(), o),
        (true, None) => (default_decision_str.clone(), Outcome::Success),
        (false, _) => (default_decision_str.clone(), Outcome::UpstreamError),
    };

    let ev = AuditEvent {
        spend: SpendEvent {
            request_id,
            ts: chrono::Utc::now(),
            agent_id: agent_id.clone(),
            provider: provider.to_string(),
            model: Some(model.to_string()),
            source: Source::Proxy,
            input_tokens: input_tok,
            output_tokens: output_tok,
            estimated_cost_cents: estimated_cents,
            actual_cost_cents: actual_cents,
            tags,
        },
        decision_str,
        binding_caps,
        upstream_status: Some(upstream_status.as_u16() as i32),
        duration_ms: elapsed_ms(started.elapsed()),
        outcome,
    };
    if audit_tx.try_send(ev).is_err() {
        tracing::warn!("audit channel full; streaming audit row dropped");
    }
    events.send(spendwall_panel::PanelEvent::SpendObserved {
        agent_id: agent_id.to_string(),
        cost_cents: actual_cents.unwrap_or(estimated_cents),
    });
}
