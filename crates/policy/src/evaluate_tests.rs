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
        limit_cents: limit,
        action,
        alert_channels: vec![],
        reset: BudgetReset::Rolling,
        team_id: None,
    }
}

fn req(cents: i64) -> SpendRequest {
    SpendRequest {
        agent_id: AgentId::parse("a1").unwrap(),
        provider: "openai".into(),
        model: "gpt-4".into(),
        tags: HashMap::new(),
        estimated_cost_cents: cents,
        app: None,
        key_id: None,
    }
}

fn req_with_app(cents: i64, app: &str) -> SpendRequest {
    SpendRequest { app: Some(app.to_string()), ..req(cents) }
}

fn cap_for_app(id: &str, app: &str, action: Action, limit: i64) -> Cap {
    Cap {
        id: CapId::parse(id).unwrap(),
        scope: ScopePredicate { app: Some(app.to_string()), ..Default::default() },
        period: Period(Duration::from_secs(3600)),
        limit_cents: limit,
        action,
        alert_channels: vec![],
        reset: BudgetReset::Rolling,
        team_id: None,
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
    let caps =
        vec![cap("approve", Action::RequireApproval, 100, 3600), cap("block", Action::Block, 100, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(80);
    counters.entry(caps[1].id.clone()).or_default().push(80);
    let d = evaluate(&req(50), &caps, &mut counters);
    assert!(d.is_blocked());
}

#[test]
fn alerts_accumulate_across_caps() {
    let caps = vec![cap("a1", Action::Alert, 100, 3600), cap("a2", Action::Alert, 100, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(80);
    counters.entry(caps[1].id.clone()).or_default().push(80);
    let d = evaluate(&req(50), &caps, &mut counters);
    assert_eq!(d.alert_caps().len(), 2);
}

#[test]
fn per_app_cap_blocks_only_named_app() {
    // Cap is scoped to "Cursor"; a request from VS Code should pass even
    // when over the cap's limit, because the cap doesn't match.
    let caps = vec![cap_for_app("c-cursor", "Cursor", Action::Block, 100)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(80);

    // Cursor request that would push over the cap → blocked.
    let d_cursor = evaluate(&req_with_app(50, "Cursor"), &caps, &mut counters);
    assert!(d_cursor.is_blocked(), "expected Cursor block, got {d_cursor:?}");

    // VS Code request: cap doesn't apply, so request is allowed even
    // though it's over the (Cursor-only) limit.
    let d_vscode = evaluate(&req_with_app(50, "VS Code"), &caps, &mut counters);
    assert!(d_vscode.is_allowed(), "expected VS Code allow, got {d_vscode:?}");
}

#[test]
fn per_app_cap_does_not_bind_anonymous() {
    // Fail-closed: a cap explicitly scoped to "Cursor" must not apply to
    // a request whose peer label couldn't be resolved (app=None). If it
    // did, an attacker could bypass the cap by spawning a child whose
    // exec path doesn't match anything in the curated table.
    let caps = vec![cap_for_app("c-cursor", "Cursor", Action::Block, 100)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(80);

    let d = evaluate(&req(50), &caps, &mut counters);
    assert!(d.is_allowed(), "anonymous request should pass app-scoped cap, got {d:?}");
}

#[test]
fn per_app_constrains_org_wide_cap() {
    // Constrain semantics: when both an org-wide cap and a per-app cap
    // are present, the request is blocked if it would exceed *either*.
    // Per-app caps never additively *raise* spend allowance — they can
    // only further restrict it.
    let org = cap("org", Action::Block, 200, 3600);
    let cursor_only = cap_for_app("c-cursor", "Cursor", Action::Block, 50);
    let caps = vec![org, cursor_only];

    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    // 40 already spent on Cursor, 0 elsewhere.
    counters.entry(caps[0].id.clone()).or_default().push(40); // org-wide bucket
    counters.entry(caps[1].id.clone()).or_default().push(40); // cursor bucket

    // Cursor request +20 → 60 on Cursor (over $50 cap) → BLOCKED even
    // though org-wide remaining budget allows it.
    let d = evaluate(&req_with_app(20, "Cursor"), &caps, &mut counters);
    assert!(d.is_blocked(), "expected Cursor block by per-app cap, got {d:?}");
}

#[test]
fn per_app_cap_alerts_dont_block() {
    // Alert action on per-app cap fires the alert but doesn't block.
    let caps = vec![cap_for_app("c-warn", "Cursor", Action::Alert, 100)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(80);

    let d = evaluate(&req_with_app(50, "Cursor"), &caps, &mut counters);
    assert!(d.is_allowed(), "alert action should not block, got {d:?}");
    assert_eq!(d.alert_caps().len(), 1);
}

#[test]
fn wildcard_app_cap_matches_any_labeled_request() {
    // app = Some("*") binds to any labeled request. Useful for "block
    // anything that's identifiable past $X, but leave anonymous traffic
    // out" rules — i.e. only enforce per-app accounting.
    let caps = vec![cap_for_app("any-app", "*", Action::Block, 50)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(40);

    let d_labeled = evaluate(&req_with_app(20, "VS Code"), &caps, &mut counters);
    assert!(d_labeled.is_blocked(), "wildcard-app cap should bind to labeled, got {d_labeled:?}");

    // Reset counters; verify "*" against anonymous still binds (because
    // "*" matches anything literally — distinct from the fail-closed
    // semantic of "Cursor" against None).
    let mut counters2: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters2.entry(caps[0].id.clone()).or_default().push(40);
    let d_anon = evaluate(&req(20), &caps, &mut counters2);
    assert!(d_anon.is_blocked(), "wildcard-app cap should also bind to anonymous, got {d_anon:?}");
}

#[test]
fn approaching_fires_on_first_crossing_of_eighty_percent() {
    // Cap limit = $1.00 (100¢). Used = 70¢ (70%). Request +15¢ → projected
    // 85¢ (85%). This is the first crossing of the 80% line, so we expect
    // an "approaching" entry on the (otherwise allowed) decision.
    let caps = vec![cap("c1", Action::Alert, 100, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(70);
    let d = evaluate(&req(15), &caps, &mut counters);
    assert!(d.is_allowed(), "expected allowed, got {d:?}");
    assert_eq!(d.approaching_caps().len(), 1, "expected one approaching cap, got {d:?}");
    assert!(d.alert_caps().is_empty(), "should not alert when under 100%, got {d:?}");
}

#[test]
fn approaching_does_not_refire_on_second_crossing() {
    // Pre-fill the counter to 85% (already past 80%), then request +5%.
    // Both `was_below` checks fail → no approaching crossing this time.
    // This is the "fire once, not on every subsequent request" property.
    let caps = vec![cap("c1", Action::Alert, 100, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(85);
    let d = evaluate(&req(5), &caps, &mut counters);
    assert!(d.is_allowed());
    assert!(
        d.approaching_caps().is_empty(),
        "approaching should not refire after threshold already crossed, got {d:?}"
    );
}

#[test]
fn approaching_fires_alongside_alert_when_request_jumps_past_both_thresholds() {
    // Cap limit = 100¢. Used = 70¢. Request +50¢ → projected 120¢: this
    // crosses 80% AND exceeds 100% in one request. The decision should
    // carry both signals — operator gets *two* notifications: an early
    // warning and the cap-exceeded alert.
    let caps = vec![cap("c1", Action::Alert, 100, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(70);
    let d = evaluate(&req(50), &caps, &mut counters);
    assert!(d.is_allowed());
    assert_eq!(d.alert_caps().len(), 1);
    assert_eq!(d.approaching_caps().len(), 1);
}

#[test]
fn approaching_recorded_on_blocked_decision() {
    // Block is terminal but the approaching signal still rides along on
    // the Blocked variant for that cap, so the dispatcher can fire both
    // notifications even on a hard-blocked request.
    let caps = vec![cap("c1", Action::Block, 100, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(70);
    let d = evaluate(&req(50), &caps, &mut counters);
    assert!(d.is_blocked());
    assert_eq!(d.approaching_caps().len(), 1, "approaching should ride along on Blocked, got {d:?}");
}

#[test]
fn approaching_does_not_fire_when_request_stays_below_threshold() {
    // Used = 50¢ (50%), request +10¢ → 60¢ (60%). Never crosses 80% line.
    let caps = vec![cap("c1", Action::Alert, 100, 3600)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    counters.entry(caps[0].id.clone()).or_default().push(50);
    let d = evaluate(&req(10), &caps, &mut counters);
    assert!(d.is_allowed());
    assert!(d.approaching_caps().is_empty());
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
