use super::decision::{Outcome, Source};
use super::event::*;
use super::ids::{AgentId, RequestId};
use chrono::Utc;

#[test]
fn spend_event_round_trip_serde() {
    let ev = SpendEvent {
        request_id: RequestId::new(),
        ts: Utc::now(),
        agent_id: AgentId::parse("a1").unwrap(),
        provider: "openai".into(),
        model: Some("gpt-4".into()),
        source: Source::Proxy,
        input_tokens: Some(100),
        output_tokens: Some(40),
        estimated_cost_cents: 12,
        actual_cost_cents: None,
        ttft_ms: Some(85),
        team_id: Some(7),
        tags: Default::default(),
    };
    let s = serde_json::to_string(&ev).unwrap();
    let back: SpendEvent = serde_json::from_str(&s).unwrap();
    assert_eq!(ev.request_id, back.request_id);
    assert_eq!(ev.estimated_cost_cents, back.estimated_cost_cents);
    assert_eq!(ev.ttft_ms, back.ttft_ms);
    assert_eq!(ev.team_id, back.team_id);
}

#[test]
fn audit_event_outcome_kill_switched_serializes() {
    let ev = AuditEvent {
        spend: SpendEvent {
            request_id: RequestId::new(),
            ts: Utc::now(),
            agent_id: AgentId::parse("a1").unwrap(),
            provider: "openai".into(),
            model: None,
            source: Source::Proxy,
            input_tokens: None,
            output_tokens: None,
            estimated_cost_cents: 0,
            actual_cost_cents: None,
            ttft_ms: None,
            team_id: None,
            tags: Default::default(),
        },
        decision_str: "blocked".into(),
        binding_caps: vec![],
        upstream_status: None,
        duration_ms: Some(120),
        outcome: Outcome::KillSwitched,
        peer: None,
    };
    let s = serde_json::to_string(&ev).unwrap();
    assert!(s.contains("\"kill_switched\""));
    // Pin the #[serde(flatten)] contract: SpendEvent fields appear at the
    // top level of the JSON, not nested under a "spend" key. If anyone
    // removes #[serde(flatten)] this assertion fails loudly.
    assert!(s.contains("\"request_id\""));
    assert!(!s.contains("\"spend\""));
}
