use super::actor::*;
use super::evaluate::SpendRequest;
use super::types::{BudgetReset, Cap, Period, PolicyState};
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
        reset: BudgetReset::Rolling,
        team_id: None,
    }
}

fn key_cap(id: &str, key_id: &str, limit: i64) -> Cap {
    Cap {
        id: CapId::parse(id).unwrap(),
        scope: ScopePredicate { key_id: Some(key_id.into()), ..Default::default() },
        period: Period(Duration::from_secs(3600)),
        limit_cents: limit,
        action: Action::Block,
        alert_channels: vec![],
        reset: BudgetReset::Rolling,
        team_id: None,
    }
}

fn keyed_req(key_id: &str, cents: i64) -> SpendRequest {
    SpendRequest {
        agent_id: AgentId::parse("a").unwrap(),
        provider: "openai".into(),
        model: "gpt-4".into(),
        tags: HashMap::new(),
        estimated_cost_cents: cents,
        app: None,
        key_id: Some(key_id.into()),
        team_id: None,
    }
}

#[tokio::test]
async fn replace_budget_caps_enforced_in_eval() {
    let engine = PolicyEngine::spawn(PolicyState { caps: vec![], kill_switch_global: false });
    engine.replace_budget_caps(vec![key_cap("key_ci", "ci", 1)]).await.unwrap();
    let d = engine.evaluate(keyed_req("ci", 5)).await.unwrap();
    assert!(d.is_blocked(), "over-limit budget cap should block the keyed request");
}

#[tokio::test]
async fn budget_caps_survive_file_caps_replace() {
    let engine = PolicyEngine::spawn(PolicyState { caps: vec![cap("c1", 100)], kill_switch_global: false });
    engine.replace_budget_caps(vec![key_cap("key_ci", "ci", 1)]).await.unwrap();
    // A caps.toml reload replaces only the file caps; budget caps must persist.
    engine
        .replace_state(PolicyState { caps: vec![cap("c2", 100)], kill_switch_global: false })
        .await
        .unwrap();
    let ids: Vec<String> = engine.snapshot().await.unwrap().caps.iter().map(|c| c.id.clone()).collect();
    assert!(ids.contains(&"c2".to_string()), "new file cap present after replace");
    assert!(ids.contains(&"key_ci".to_string()), "budget cap survived the file-caps replace");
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
        team_id: None,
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
        team_id: None,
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
        team_id: None,
    };
    let d = engine.evaluate(req).await.unwrap();
    assert!(d.is_blocked());
}
