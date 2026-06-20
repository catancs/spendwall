//! Tier 2 — team-aware cap ENFORCEMENT (the money/spend-decision path).
//!
//! Companion to `caps_teams_e2e` (which proves cap OWNERSHIP/VISIBILITY). These
//! tests prove that a team-scoped cap (`team_id = Some(t)`) actually *enforces*
//! only against its own team's spend, end-to-end through a REAL policy-check
//! entry point — the proxy `/v1/messages` pre-spend check.
//!
//! Why the proxy path: the proxy resolves a request's team from
//! `agent_assignments[agent_id]` via the SAME `AgentTeamResolver` the audit
//! writer uses at ingest, so this exercises the production single-source-of-truth
//! resolution. Assignments are settable in-test via `teams.assign_agent`, and a
//! Block decision short-circuits to a 402 BEFORE any upstream call, so the dead
//! test upstream is irrelevant on the blocked path. A request the team cap does
//! NOT bind to falls through to the (unreachable) upstream → 502, which is the
//! observable signal that the team cap did not apply.
//!
//! Semantics asserted (all four decided cases):
//!   1. team-A cap blocks a request resolved to team A;
//!   2. team-A cap does NOT block a request resolved to team B;
//!   3. team-A cap does NOT block an UNTEAMED (unassigned-agent) request;
//!   4. a GLOBAL (`team_id = None`) cap blocks regardless of request team.
#![allow(non_snake_case)]

use spendwall_core::{Action, CapId, ScopePredicate};
use spendwall_integration::{DaemonOpts, TestDaemon};
use spendwall_policy::types::{Cap, Period, PolicyState};

/// A rolling Block cap at `limit` cents scoped to `team_id` (None = global).
fn cap(id: &str, limit: i64, team_id: Option<i64>) -> Cap {
    Cap {
        id: CapId::parse(id).unwrap(),
        scope: ScopePredicate::default(),
        period: Period(std::time::Duration::from_secs(86_400)),
        limit_cents: limit,
        action: Action::Block,
        alert_channels: vec![],
        reset: spendwall_policy::BudgetReset::Rolling,
        team_id,
    }
}

/// POST a minimal Anthropic request to the proxy as `agent_id` and return the
/// HTTP status code. A team-scoped Block short-circuits to 402; a request the
/// cap does not bind reaches the dead upstream → 502.
async fn proxy_status(d: &TestDaemon, agent_id: &str) -> u16 {
    let url = format!("{}/v1/messages", d.proxy_url());
    reqwest::Client::new()
        .post(&url)
        .header("content-type", "application/json")
        .header("spendwall-agent", agent_id)
        .body(
            r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}],"max_tokens":10}"#,
        )
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// POST as `agent_id` and return the blocking cap_id from the 402 body (or panic
/// if the status wasn't 402 — used where we assert a SPECIFIC cap blocked).
async fn proxy_blocked_cap(d: &TestDaemon, agent_id: &str) -> String {
    let url = format!("{}/v1/messages", d.proxy_url());
    let resp = reqwest::Client::new()
        .post(&url)
        .header("content-type", "application/json")
        .header("spendwall-agent", agent_id)
        .body(
            r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}],"max_tokens":10}"#,
        )
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 402, "expected 402 for {agent_id}");
    let v: serde_json::Value = resp.json().await.unwrap();
    v["error"]["cap_id"].as_str().unwrap().to_string()
}

/// The proxy's agent→team resolver caches assignments on a 50ms TTL (set in the
/// test harness). Sleep past it so an assignment written mid-test is visible to
/// the next proxy request. Generous margin keeps the test non-flaky.
async fn await_resolver_ttl() {
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
}

/// Cases 1–3 in one daemon: a team-A cap (tight, Block) enforces against team A
/// ONLY. Team B and an unteamed (unassigned) agent slip past it to the upstream.
#[tokio::test]
async fn caps_team_enforcement_e2e__team_cap_binds_only_its_team() {
    // Single team-A cap, limit 1 → any non-trivial estimate trips it.
    let opts = DaemonOpts { caps: vec![cap("teamA_tight", 1, None)], ..Default::default() };
    let d = TestDaemon::start_with(opts).await.unwrap();

    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();

    // Re-seed the cap with the real team-A id now that the team exists. (The
    // policy engine holds caps directly; replace_state swaps the whole set.)
    d.state
        .policy
        .replace_state(PolicyState {
            caps: vec![cap("teamA_tight", 1, Some(team_a.id))],
            kill_switch_global: false,
        })
        .await
        .unwrap();

    // Assign agent-A → team A, agent-B → team B; agent-none stays unassigned.
    d.state.teams.assign_agent("agent-A", team_a.id).await.unwrap();
    d.state.teams.assign_agent("agent-B", team_b.id).await.unwrap();
    await_resolver_ttl().await;

    // Case 1: team-A request → blocked BY the team-A cap (402, cap_id matches).
    assert_eq!(
        proxy_blocked_cap(&d, "agent-A").await,
        "teamA_tight",
        "team-A agent must be blocked by the team-A cap"
    );

    // Case 2: team-B request → NOT blocked by the team-A cap. The cap doesn't
    // apply, so the request falls through to the dead upstream → 502 (never 402).
    assert_eq!(
        proxy_status(&d, "agent-B").await,
        502,
        "team-B agent must NOT be blocked by the team-A cap (reaches upstream → 502)"
    );

    // Case 3: unteamed (unassigned agent) request → also NOT blocked by the
    // team-A cap; reaches upstream → 502. An unteamed request matches only globals.
    assert_eq!(
        proxy_status(&d, "agent-none").await,
        502,
        "unteamed agent must NOT be blocked by the team-A cap (reaches upstream → 502)"
    );

    d.shutdown().await;
}

/// Case 4: a GLOBAL cap (`team_id = None`) blocks regardless of the request's
/// resolved team — team A, team B, and an unteamed agent are ALL blocked by it.
#[tokio::test]
async fn caps_team_enforcement_e2e__global_cap_blocks_every_team() {
    let opts = DaemonOpts { caps: vec![cap("global_tight", 1, None)], ..Default::default() };
    let d = TestDaemon::start_with(opts).await.unwrap();

    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    d.state.teams.assign_agent("agent-A", team_a.id).await.unwrap();
    d.state.teams.assign_agent("agent-B", team_b.id).await.unwrap();
    await_resolver_ttl().await;

    // All three (team A, team B, unteamed) are blocked by the global cap.
    for agent in ["agent-A", "agent-B", "agent-none"] {
        assert_eq!(
            proxy_blocked_cap(&d, agent).await,
            "global_tight",
            "{agent} must be blocked by the global cap"
        );
    }

    d.shutdown().await;
}

/// Adversarial isolation: with BOTH a team-A cap and a team-B cap (each tight),
/// a team-A agent trips ONLY the team-A cap and a team-B agent ONLY the team-B
/// cap — neither team's cap can block the other team's spend.
#[tokio::test]
async fn caps_team_enforcement_e2e__two_team_caps_do_not_cross_block() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();

    d.state
        .policy
        .replace_state(PolicyState {
            caps: vec![cap("only_A", 1, Some(team_a.id)), cap("only_B", 1, Some(team_b.id))],
            kill_switch_global: false,
        })
        .await
        .unwrap();
    d.state.teams.assign_agent("agent-A", team_a.id).await.unwrap();
    d.state.teams.assign_agent("agent-B", team_b.id).await.unwrap();
    await_resolver_ttl().await;

    assert_eq!(proxy_blocked_cap(&d, "agent-A").await, "only_A", "team-A agent blocked by only_A");
    assert_eq!(proxy_blocked_cap(&d, "agent-B").await, "only_B", "team-B agent blocked by only_B");
    // An unassigned agent trips neither team cap → reaches upstream → 502.
    assert_eq!(
        proxy_status(&d, "agent-none").await,
        502,
        "unteamed agent must trip neither team cap"
    );

    d.shutdown().await;
}
