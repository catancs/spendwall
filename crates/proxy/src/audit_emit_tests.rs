use super::audit_emit::{emit_blocked_audit, emit_unreachable_audit};
use spendwall_core::{ids::AgentId, ids::CapId, Outcome, Source};
use std::collections::HashMap;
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
        100,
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
        emit_blocked_audit(
            &tx, &agent, "anthropic", None, cap.clone(),
            1, 0, HashMap::new(), Duration::ZERO,
        )
        .await;
    }
    // Reaching here without panic is the assertion.
}
