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
        team_id: None,
    }
}

fn req_with_app(cents: i64, app: &str) -> SpendRequest {
    SpendRequest { app: Some(app.to_string()), ..req(cents) }
}

/// A request resolved to `team` (Tier 2 team-aware enforcement tests).
fn req_for_team(cents: i64, team: Option<i64>) -> SpendRequest {
    SpendRequest { team_id: team, ..req(cents) }
}

/// A cap scoped to `team` (None = global) at `limit` cents, Block action.
fn cap_for_team(id: &str, team: Option<i64>, limit: i64) -> Cap {
    Cap { team_id: team, ..cap(id, Action::Block, limit, 3600) }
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

// ── Tier 2: team-aware cap ENFORCEMENT (money path) ──────────────────────────
//
// Semantics under test (decided, not redesigned here):
//   1. cap.team_id = Some(A) matches a request IFF req.team_id == Some(A) AND
//      the scope predicate matches (team is an additional AND filter).
//   2. cap.team_id = None is GLOBAL — matches any request subject to scope.
//   3. req.team_id = None (unteamed) NEVER matches a team-scoped cap; only globals.
// `cap_for_team`/`req_for_team` use Block @ a given limit and an all-`*` scope,
// so isolating team behavior from scope. limit=0 => any non-zero spend trips it.

/// Pull the blocking cap id out of a decision, or fail the assertion.
fn blocked_cap_id(d: &spendwall_core::PolicyDecision) -> String {
    match d {
        spendwall_core::PolicyDecision::Blocked { cap_id, .. } => cap_id.to_string(),
        other => panic!("expected Blocked, got {other:?}"),
    }
}

/// Case 1: a team-A cap (limit 0) blocks a request resolved to team A — its own
/// team's spend is exactly what a team-scoped cap is meant to constrain.
#[test]
fn team_cap_blocks_request_in_its_own_team() {
    let team_a = 1;
    let caps = vec![cap_for_team("capA", Some(team_a), 0)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    let d = evaluate(&req_for_team(50, Some(team_a)), &caps, &mut counters);
    assert!(d.is_blocked(), "team-A cap must block a team-A request, got {d:?}");
    assert_eq!(blocked_cap_id(&d), "capA");
}

/// Case 2: a request resolved to team B is NOT blocked by the team-A cap (it
/// doesn't apply); only a co-resident GLOBAL cap can block it. Adversarial: the
/// tight (limit-0) cap is the team-A one — if team filtering were missing, the
/// team-B request would be wrongly blocked by capA instead of the global.
#[test]
fn team_cap_does_not_block_request_in_other_team_only_global_does() {
    let (team_a, team_b) = (1, 2);
    // Team-A cap is tight (0); the GLOBAL cap is the only one that should bind.
    let caps = vec![cap_for_team("capA", Some(team_a), 0), cap_for_team("capG", None, 100)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();

    // Under the global limit → allowed (team-A cap must NOT apply to team B).
    let d_ok = evaluate(&req_for_team(50, Some(team_b)), &caps, &mut counters);
    assert!(d_ok.is_allowed(), "team-A cap must not bind a team-B request; got {d_ok:?}");

    // Over the global limit → blocked, and specifically by the GLOBAL cap, never
    // by the team-A cap.
    let mut counters2: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    let d_block = evaluate(&req_for_team(150, Some(team_b)), &caps, &mut counters2);
    assert!(d_block.is_blocked());
    assert_eq!(blocked_cap_id(&d_block), "capG", "only the global cap may block a team-B request");
}

/// Case 3: an UNTEAMED request (team_id = None) never matches a team-scoped cap;
/// it is blocked only by a global cap. The two halves assert both directions:
/// the team-A cap (tight) does NOT bind, and the global cap (tight) DOES.
#[test]
fn unteamed_request_matches_only_global_caps() {
    let team_a = 1;
    // Team-scoped cap is tight; unteamed request must slip past it.
    let team_caps = vec![cap_for_team("capA", Some(team_a), 0)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    let d_unteamed = evaluate(&req_for_team(50, None), &team_caps, &mut counters);
    assert!(d_unteamed.is_allowed(), "unteamed request must NOT match a team-scoped cap; got {d_unteamed:?}");

    // A GLOBAL tight cap, by contrast, blocks the same unteamed request.
    let global_caps = vec![cap_for_team("capG", None, 0)];
    let mut counters2: HashMap<CapId, SpendWindowCounter> = HashMap::new();
    let d_global = evaluate(&req_for_team(50, None), &global_caps, &mut counters2);
    assert!(d_global.is_blocked(), "a global cap must block an unteamed request");
    assert_eq!(blocked_cap_id(&d_global), "capG");
}

/// Case 4: a GLOBAL cap (team_id = None) blocks regardless of the request's
/// resolved team — team A, team B, and unteamed all trip the same tight global.
#[test]
fn global_cap_blocks_regardless_of_request_team() {
    let caps = vec![cap_for_team("capG", None, 0)];
    for team in [Some(1), Some(2), None] {
        let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
        let d = evaluate(&req_for_team(50, team), &caps, &mut counters);
        assert!(d.is_blocked(), "global cap must block request team={team:?}; got {d:?}");
        assert_eq!(blocked_cap_id(&d), "capG");
    }
}

/// Cross-check: a team-A cap binds ONLY to team A, not to a *different* team id,
/// even when both ids are non-None (guards against e.g. truthiness/Some-vs-Some
/// confusion in the filter). Team-A spend is isolated from team-B's counter too:
/// team-B spend must not consume the team-A cap's window.
#[test]
fn team_caps_isolate_per_team_counters_and_match() {
    let (team_a, team_b) = (10, 20);
    let caps = vec![cap_for_team("capA", Some(team_a), 100), cap_for_team("capB", Some(team_b), 100)];
    let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();

    // Drive team-B spend up to its cap. This must NOT count against team-A's cap.
    let _ = evaluate(&req_for_team(90, Some(team_b)), &caps, &mut counters);
    // A team-A request of 90 is still under team-A's own (untouched) 100 cap.
    let d_a = evaluate(&req_for_team(90, Some(team_a)), &caps, &mut counters);
    assert!(d_a.is_allowed(), "team-B spend must not consume team-A's cap window; got {d_a:?}");
    // But a second team-B request that would exceed team-B's 100 cap is blocked
    // by capB (90 already spent + 50 = 140 > 100), proving team-B's counter advanced.
    let d_b = evaluate(&req_for_team(50, Some(team_b)), &caps, &mut counters);
    assert!(d_b.is_blocked());
    assert_eq!(blocked_cap_id(&d_b), "capB");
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
