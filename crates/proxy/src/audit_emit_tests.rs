#![allow(non_snake_case)]
use super::audit_emit::{
    emit_blocked_audit, emit_streaming_audit, emit_unreachable_audit, StreamingAuditCtx,
};
use crate::cancellation::CancelOutcome;
use spendwall_config::schema::{ModelPrice, PricingTable};
use spendwall_core::{ids::AgentId, ids::CapId, Outcome, Source};
use spendwall_panel::PanelEventSender;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

#[tokio::test]
async fn emit_blocked_audit__pushes_event_with_cap_blocked_outcome() {
    let (tx, mut rx) = mpsc::channel(8);
    let agent = AgentId::parse("agent-x").unwrap();
    let cap = CapId::parse("daily-100").unwrap();
    let mut tags = HashMap::new();
    tags.insert("env".into(), "prod".into());

    emit_blocked_audit(
        &tx,
        &agent,
        "anthropic",
        Some("claude-3-5-sonnet-20241022".into()),
        cap.clone(),
        12345,
        tags.clone(),
        Duration::from_millis(5),
    )
    .await;

    let ev = rx.try_recv().expect("audit row should be queued");
    assert_eq!(ev.outcome, Outcome::CapBlocked);
    assert_eq!(ev.spend.agent_id, agent);
    assert_eq!(ev.spend.provider, "anthropic");
    assert_eq!(ev.spend.estimated_cost_cents, 12345);
    assert_eq!(ev.spend.actual_cost_cents, None);
    assert_eq!(ev.spend.source, Source::Proxy);
    assert_eq!(ev.binding_caps, vec![cap]);
    assert_eq!(ev.decision_str, "blocked");
    assert!(ev.duration_ms.unwrap() >= 5);
    assert_eq!(ev.spend.tags, tags);
}

#[tokio::test]
async fn emit_unreachable_audit__pushes_event_with_upstream_unreachable_outcome() {
    let (tx, mut rx) = mpsc::channel(8);
    let agent = AgentId::parse("agent-y").unwrap();

    emit_unreachable_audit(
        &tx,
        &agent,
        "openai",
        Some("gpt-4o".into()),
        77,
        HashMap::new(),
        Duration::from_millis(20),
    )
    .await;

    let ev = rx.try_recv().expect("audit row should be queued");
    assert_eq!(ev.outcome, Outcome::UpstreamUnreachable);
    assert_eq!(ev.decision_str, "allowed");
    assert_eq!(ev.spend.estimated_cost_cents, 77);
    assert_eq!(ev.binding_caps.len(), 0);
}

#[tokio::test]
async fn emit_blocked_audit__try_send_does_not_panic_on_full_channel() {
    let (tx, _rx) = mpsc::channel(1);
    let agent = AgentId::parse("agent-z").unwrap();
    let cap = CapId::parse("c").unwrap();
    for _ in 0..3 {
        emit_blocked_audit(&tx, &agent, "anthropic", None, cap.clone(), 1, HashMap::new(), Duration::ZERO)
            .await;
    }
    // Reaching here without panic is the assertion.
}

fn test_pricing() -> Arc<PricingTable> {
    Arc::new(PricingTable {
        models: vec![ModelPrice {
            provider: "anthropic".into(),
            name: "claude-test".into(),
            input_cents_per_1m: 300,
            output_cents_per_1m: 1500,
        }],
    })
}

fn make_streaming_ctx(cancel_outcome: CancelOutcome, input_tokens_hint: i64) -> StreamingAuditCtx {
    StreamingAuditCtx {
        agent_id: AgentId::parse("agent-cancel").unwrap(),
        request_id: spendwall_core::ids::RequestId::new(),
        provider: "anthropic".into(),
        model: "claude-test".into(),
        tags: HashMap::new(),
        pricing: test_pricing(),
        default_decision_str: "allowed".into(),
        binding_caps: vec![],
        approval_audit_override: None,
        started: std::time::Instant::now(),
        estimated_cents: input_tokens_hint,
        upstream_status: http::StatusCode::OK,
        cancel_outcome,
        ttft_ms: Some(42),
    }
}

#[tokio::test]
async fn emit_streaming_audit__kill_switched_uses_partial_cost_estimate() {
    let (tx, mut rx) = mpsc::channel(8);
    let events = PanelEventSender::new();
    // 400 bytes_seen → partial_output_tokens = 400/4 = 100
    let ctx = make_streaming_ctx(CancelOutcome::KillSwitched { bytes_seen: 400 }, 0);
    let pricing = test_pricing();
    let expected_output_tok: i64 = 100;
    let expected_cents =
        pricing.lookup("anthropic", "claude-test").unwrap().estimate_cents(0, expected_output_tok);

    emit_streaming_audit(&tx, &events, ctx, None).await;

    let ev = rx.try_recv().expect("audit row should be queued");
    assert_eq!(ev.outcome, Outcome::KillSwitched);
    assert_eq!(ev.decision_str, "kill_switched");
    assert_eq!(ev.spend.output_tokens, Some(expected_output_tok));
    assert_eq!(ev.spend.actual_cost_cents, Some(expected_cents));
    // TTFT from the ctx propagates onto the persisted SpendEvent row.
    assert_eq!(ev.spend.ttft_ms, Some(42));
}

#[tokio::test]
async fn emit_streaming_audit__client_dropped_maps_to_outcome_and_decision() {
    let (tx, mut rx) = mpsc::channel(8);
    let events = PanelEventSender::new();
    // 200 bytes_seen → partial_output_tokens = 200/4 = 50
    let ctx = make_streaming_ctx(CancelOutcome::ClientDropped { bytes_seen: 200 }, 0);
    let pricing = test_pricing();
    let expected_output_tok: i64 = 50;
    let expected_cents =
        pricing.lookup("anthropic", "claude-test").unwrap().estimate_cents(0, expected_output_tok);

    emit_streaming_audit(&tx, &events, ctx, None).await;

    let ev = rx.try_recv().expect("audit row should be queued");
    assert_eq!(ev.outcome, Outcome::ClientCancelled);
    assert_eq!(ev.decision_str, "client_cancelled");
    assert_eq!(ev.spend.output_tokens, Some(expected_output_tok));
    assert_eq!(ev.spend.actual_cost_cents, Some(expected_cents));
}
