use super::evaluate::*;
use super::types::*;
use crate::counter::SpendWindowCounter;
use spendwall_core::{Action, AgentId, CapId, ScopePredicate};
use std::collections::HashMap;
use std::time::Duration;

fn cap(id: &str, action: Action, limit: i64, period_secs: u64) -> Cap {
    Cap {
        id: CapId::parse(id).unwrap(),
        scope: ScopePredicate::default(),
        period: Period(Duration::from_secs(period_secs)),
        limit_cents: limit, action,
        alert_channels: vec![],
    }
}

fn req(cents: i64) -> SpendRequest {
    SpendRequest {
        agent_id: AgentId::parse("a1").unwrap(),
        provider: "openai".into(),
        model: "gpt-4".into(),
        tags: HashMap::new(),
        estimated_cost_cents: cents,
    }
}

#[test]
fn allowed_when_under_limit() {
    let caps = vec![cap("c1", Action::Block, 1000, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    let d = evaluate(&req(50), &caps, &mut counters);
    assert!(d.is_allowed());
}

#[test]
fn blocked_when_over_limit_with_block_action() {
    let caps = vec![cap("c1", Action::Block, 100, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(80);
    let d = evaluate(&req(50), &caps, &mut counters);
    assert!(d.is_blocked());
}

#[test]
fn alerts_when_over_limit_with_alert_action() {
    let caps = vec![cap("c1", Action::Alert, 100, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(80);
    let d = evaluate(&req(50), &caps, &mut counters);
    assert!(d.is_allowed());
    assert_eq!(d.alert_caps().len(), 1);
}

#[test]
fn approval_required_when_over_with_require_approval() {
    let caps = vec![cap("c1", Action::RequireApproval, 100, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(80);
    let d = evaluate(&req(50), &caps, &mut counters);
    assert!(d.is_approval_required());
}

#[test]
fn most_restrictive_wins_block_beats_approval() {
    let caps = vec![
        cap("approve", Action::RequireApproval, 100, 3600),
        cap("block",   Action::Block,           100, 3600),
    ];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(80);
    counters.entry(caps[1].id.clone()).or_default().push(80);
    let d = evaluate(&req(50), &caps, &mut counters);
    assert!(d.is_blocked());
}

#[test]
fn alerts_accumulate_across_caps() {
    let caps = vec![
        cap("a1", Action::Alert, 100, 3600),
        cap("a2", Action::Alert, 100, 3600),
    ];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(80);
    counters.entry(caps[1].id.clone()).or_default().push(80);
    let d = evaluate(&req(50), &caps, &mut counters);
    assert_eq!(d.alert_caps().len(), 2);
}

proptest::proptest! {
    #[test]
    fn proptest_optimistic_increment_is_observable(amount in 1i64..1000, cap_limit in 1i64..1_000_000) {
        let caps = vec![cap("c1", Action::Alert, cap_limit, 3600)];
        let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
        let _ = evaluate(&req(amount), &caps, &mut counters);
        let used = counters.get_mut(&caps[0].id).unwrap().sum_in_window(Duration::from_secs(3600));
        proptest::prop_assert_eq!(used, amount);
    }

    #[test]
    fn proptest_allow_when_strictly_under(used in 0i64..1000, req_amount in 1i64..1000, slack in 1i64..10_000) {
        let limit = used + req_amount + slack;
        let caps = vec![cap("c1", Action::Block, limit, 3600)];
        let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
        if used > 0 { counters.entry(caps[0].id.clone()).or_default().push(used); }
        let d = evaluate(&req(req_amount), &caps, &mut counters);
        proptest::prop_assert!(d.is_allowed());
    }

    #[test]
    fn proptest_block_when_strictly_over(used in 1i64..1000, req_amount in 1i64..1000) {
        let limit = used;
        if used + req_amount <= limit { return Ok(()); }
        let caps = vec![cap("c1", Action::Block, limit, 3600)];
        let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
        counters.entry(caps[0].id.clone()).or_default().push(used);
        let d = evaluate(&req(req_amount), &caps, &mut counters);
        proptest::prop_assert!(d.is_blocked());
    }
}
