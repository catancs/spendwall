use super::actor::*;
use super::evaluate::SpendRequest;
use super::types::{Cap, Period, PolicyState};
use spendwall_core::{Action, AgentId, CapId, ScopePredicate};
use std::collections::HashMap;
use std::time::Duration;

fn cap(id: &str, limit: i64) -> Cap {
    Cap {
        id: CapId::parse(id).unwrap(),
        scope: ScopePredicate::default(),
        period: Period(Duration::from_secs(3600)),
        limit_cents: limit,
        action: Action::Block,
        alert_channels: vec![],
    }
}

#[tokio::test]
async fn actor_evaluates_via_command() {
    let initial = PolicyState { caps: vec![cap("c1", 100)], kill_switch_global: false };
    let engine = PolicyEngine::spawn(initial);
    let req = SpendRequest {
        agent_id: AgentId::parse("a1").unwrap(),
        provider: "openai".into(),
        model: "gpt-4".into(),
        tags: HashMap::new(),
        estimated_cost_cents: 50,
        app: None,
        key_id: None,
    };
    let d = engine.evaluate(req).await.unwrap();
    assert!(d.is_allowed());
}

#[tokio::test]
async fn actor_state_replace_swaps_caps() {
    let engine = PolicyEngine::spawn(PolicyState { caps: vec![], kill_switch_global: false });
    engine.replace_state(PolicyState { caps: vec![cap("new", 1)], kill_switch_global: false }).await.unwrap();
    let req = SpendRequest {
        agent_id: AgentId::parse("a").unwrap(),
        provider: "openai".into(),
        model: "gpt-4".into(),
        tags: HashMap::new(),
        estimated_cost_cents: 5,
        app: None,
        key_id: None,
    };
    let d = engine.evaluate(req).await.unwrap();
    assert!(d.is_blocked());
}

#[tokio::test]
async fn actor_kill_switch_blocks_globally() {
    let engine = PolicyEngine::spawn(PolicyState::default());
    engine.kill_switch_global(true, "test".into()).await.unwrap();
    let req = SpendRequest {
        agent_id: AgentId::parse("a").unwrap(),
        provider: "openai".into(),
        model: "gpt-4".into(),
        tags: HashMap::new(),
        estimated_cost_cents: 1,
        app: None,
        key_id: None,
    };
    let d = engine.evaluate(req).await.unwrap();
    assert!(d.is_blocked());
}
