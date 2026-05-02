use spendwall_audit::AuditEventTx;
use spendwall_core::{
    ids::{AgentId, CapId, RequestId},
    AuditEvent, Outcome, Source, SpendEvent,
};
use std::collections::HashMap;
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
