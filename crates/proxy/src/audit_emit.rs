use crate::cancellation::CancelOutcome;
use crate::streaming::{AnthropicUsage, OpenAIUsage};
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
            ttft_ms: None,
            // Proxy path: team attribution is resolved by the audit writer from
            // agent_assignments[agent_id] (Tier 2 §5.3). None here → writer fills it.
            team_id: None,
            tags,
        },
        decision_str: "blocked".into(),
        binding_caps: vec![cap_id],
        upstream_status: None,
        duration_ms: elapsed_ms(elapsed),
        outcome: Outcome::CapBlocked,
        peer: None,
    };
    if audit_tx.try_send(ev).is_err() {
        tracing::warn!("audit channel full; cap_blocked row dropped");
    }
}

/// Audit a request refused by the rate limiter (429). Mirrors
/// [`emit_blocked_audit`] but tags the row `decision_str = "rate_limited"` and
/// records the tripped rule id (prefixed `rl_`) in `binding_caps` so audit
/// queries can attribute the refusal. Reuses `Outcome::CapBlocked` (the closest
/// "refused before upstream dispatch" outcome) rather than widening the closed
/// `Outcome` enum + its migrations; the `decision_str` disambiguates.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn emit_rate_limited_audit(
    audit_tx: &AuditEventTx,
    agent_id: &AgentId,
    provider: &str,
    model: Option<String>,
    ratelimit_id: &str,
    estimated_cents: i64,
    tags: HashMap<String, String>,
    elapsed: Duration,
) {
    // Best-effort tag: rate-limit ids share CapId's charset in practice; if a
    // rule id contains a char CapId rejects, drop it from binding_caps rather
    // than fail the audit (the decision_str still records the refusal).
    let binding = CapId::parse(&format!("rl_{ratelimit_id}")).map(|c| vec![c]).unwrap_or_default();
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
            ttft_ms: None,
            tags,
            // Left None here; the audit writer backfills team from agent_id at
            // ingest via the shared AgentTeamResolver (same as the other proxy
            // emit_* paths), so a rate-limited event still attributes to a team.
            team_id: None,
        },
        decision_str: "rate_limited".into(),
        binding_caps: binding,
        upstream_status: None,
        duration_ms: elapsed_ms(elapsed),
        outcome: Outcome::CapBlocked,
        peer: None,
    };
    if audit_tx.try_send(ev).is_err() {
        tracing::warn!("audit channel full; rate_limited row dropped");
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
            ttft_ms: None,
            // Proxy path: team attribution is resolved by the audit writer from
            // agent_assignments[agent_id] (Tier 2 §5.3). None here → writer fills it.
            team_id: None,
            tags,
        },
        decision_str: "allowed".into(),
        binding_caps: Vec::new(),
        upstream_status: None,
        duration_ms: elapsed_ms(elapsed),
        outcome: Outcome::UpstreamUnreachable,
        peer: None,
    };
    if audit_tx.try_send(ev).is_err() {
        tracing::warn!("audit channel full; upstream_unreachable row dropped");
    }
}

/// Provider-agnostic context for the post-stream audit row. Both the
/// Anthropic and OpenAI streaming branches construct this once at the top
/// of the spawned finalizer; the only per-provider variation is which
/// Usage type the side-channel parser reports, which is normalized to
/// `(Option<i64>, Option<i64>)` before we get here.
///
/// Lifetime-free (`'static`) so it can be moved into the spawned task.
pub(crate) struct StreamingAuditCtx {
    pub agent_id: AgentId,
    pub request_id: RequestId,
    pub provider: String,
    pub model: String,
    pub tags: HashMap<String, String>,
    pub pricing: Arc<PricingTable>,
    pub default_decision_str: String,
    pub binding_caps: Vec<CapId>,
    pub approval_audit_override: Option<(&'static str, Outcome)>,
    pub started: std::time::Instant,
    pub estimated_cents: i64,
    pub upstream_status: http::StatusCode,
    /// How the stream ended — completed naturally, kill-switched, or client
    /// dropped the connection. Drives `outcome` and `decision_str` in the
    /// audit row; also used to compute a partial cost estimate when we don't
    /// have full usage token counts (the reconciler will correct later).
    pub cancel_outcome: CancelOutcome,
    /// Time-to-first-token in milliseconds (first streamed byte minus upstream
    /// dispatch). `None` when no byte ever streamed (empty/errored/cancelled
    /// before first chunk). Persisted to `spend_events.ttft_ms`; content-free.
    pub ttft_ms: Option<i64>,
}

/// Emit the post-stream audit row given a context and a normalized
/// `(input_tokens, output_tokens)` pair. Drives panel notification and
/// the audit channel; mirrors the buffered branch's outcome mapping
/// (Success on 2xx, UpstreamError on non-2xx) so streaming/buffered are
/// observably equivalent. For cancelled streams the `cancel_outcome` on
/// the context takes precedence over the status-based mapping.
async fn emit_streaming_audit_inner(
    audit_tx: &AuditEventTx,
    events: &PanelEventSender,
    ctx: StreamingAuditCtx,
    input_tok: Option<i64>,
    output_tok: Option<i64>,
) {
    let success = ctx.upstream_status.is_success();
    let ttft_ms = ctx.ttft_ms;

    let (decision_str, outcome, actual_cents, effective_output_tok) = match ctx.cancel_outcome {
        CancelOutcome::KillSwitched { bytes_seen } => {
            // Partial cost estimate: bytes_seen / 4 is a rough output-token
            // proxy. The reconciler will correct this later once the real
            // token counts are available. This estimate matters more for
            // audit visibility than for precise billing.
            // Set output_tokens to match the cents estimate so the row is internally consistent
            // (output_tokens=NULL ↔ actual_cost_cents=NULL). The reconciler will overwrite both later.
            let partial_output_tokens = (bytes_seen / 4) as i64;
            let partial_cents = ctx
                .pricing
                .lookup(&ctx.provider, &ctx.model)
                .map(|p| p.estimate_cents(input_tok.unwrap_or(0), partial_output_tokens));
            ("kill_switched".to_string(), Outcome::KillSwitched, partial_cents, Some(partial_output_tokens))
        }
        CancelOutcome::ClientDropped { bytes_seen } => {
            // Same partial estimate approach as KillSwitched.
            // Set output_tokens to match the cents estimate so the row is internally consistent
            // (output_tokens=NULL ↔ actual_cost_cents=NULL). The reconciler will overwrite both later.
            let partial_output_tokens = (bytes_seen / 4) as i64;
            let partial_cents = ctx
                .pricing
                .lookup(&ctx.provider, &ctx.model)
                .map(|p| p.estimate_cents(input_tok.unwrap_or(0), partial_output_tokens));
            (
                "client_cancelled".to_string(),
                Outcome::ClientCancelled,
                partial_cents,
                Some(partial_output_tokens),
            )
        }
        CancelOutcome::Completed { .. } => {
            // Normal completion: use existing success/upstream-error mapping.
            let cents = if success {
                ctx.pricing
                    .lookup(&ctx.provider, &ctx.model)
                    .map(|p| p.estimate_cents(input_tok.unwrap_or(0), output_tok.unwrap_or(0)))
            } else {
                None
            };
            let (d, o) = match (success, ctx.approval_audit_override) {
                (true, Some((d, o))) => (d.to_string(), o),
                (true, None) => (ctx.default_decision_str, Outcome::Success),
                (false, _) => (ctx.default_decision_str, Outcome::UpstreamError),
            };
            (d, o, cents, output_tok)
        }
    };

    let ev = AuditEvent {
        spend: SpendEvent {
            request_id: ctx.request_id,
            ts: chrono::Utc::now(),
            agent_id: ctx.agent_id.clone(),
            provider: ctx.provider,
            model: Some(ctx.model),
            source: Source::Proxy,
            input_tokens: input_tok,
            output_tokens: effective_output_tok,
            estimated_cost_cents: ctx.estimated_cents,
            actual_cost_cents: actual_cents,
            ttft_ms,
            // Proxy path: team resolved by the audit writer from agent_assignments.
            team_id: None,
            tags: ctx.tags,
        },
        decision_str,
        binding_caps: ctx.binding_caps,
        upstream_status: Some(ctx.upstream_status.as_u16() as i32),
        duration_ms: elapsed_ms(ctx.started.elapsed()),
        outcome,
        peer: None,
    };
    if audit_tx.try_send(ev).is_err() {
        tracing::warn!("audit channel full; streaming audit row dropped");
    }
    events.send(spendwall_panel::PanelEvent::SpendObserved {
        agent_id: ctx.agent_id.to_string(),
        cost_cents: actual_cents.unwrap_or(ctx.estimated_cents),
    });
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
pub(crate) async fn emit_streaming_audit(
    audit_tx: &AuditEventTx,
    events: &PanelEventSender,
    ctx: StreamingAuditCtx,
    usage: Option<AnthropicUsage>,
) {
    let (input_tok, output_tok) = match usage {
        Some(u) => (Some(u.input_tokens), Some(u.output_tokens)),
        None => (None, None),
    };
    emit_streaming_audit_inner(audit_tx, events, ctx, input_tok, output_tok).await;
}

/// Emit the post-stream audit row for an OpenAI SSE-streaming request.
///
/// Same shape and semantics as `emit_streaming_audit`; differs only in the
/// usage-field source (`prompt_tokens`/`completion_tokens`) which is
/// normalized to `(input_tokens, output_tokens)` for the audit row.
pub(crate) async fn emit_streaming_audit_openai(
    audit_tx: &AuditEventTx,
    events: &PanelEventSender,
    ctx: StreamingAuditCtx,
    usage: Option<OpenAIUsage>,
) {
    let (input_tok, output_tok) = match usage {
        Some(u) => (Some(u.prompt_tokens), Some(u.completion_tokens)),
        None => (None, None),
    };
    emit_streaming_audit_inner(audit_tx, events, ctx, input_tok, output_tok).await;
}
