//! Tier 2 — CAPS team-scoping (ownership + management + visibility).
//!
//! Closes the last teams gap: caps gained a `team_id`, so they now match the same
//! ownership/visibility model teams already give virtual keys and spend. These
//! tests prove:
//!   * MANAGEMENT — a team-A `member` can CRUD a team-A cap but gets 403 creating,
//!     replacing, or deleting a team-B cap OR a global/unassigned (`team_id=None`)
//!     cap.
//!   * VISIBILITY — `GET /api/caps` and `GET /api/forecast` for a team-A non-admin
//!     exclude team-B caps and global (`None`) caps; admin sees all.
//!
//! caps.toml in the test harness is a per-process shared temp file, so every test
//! uses UNIQUE cap ids and asserts on the presence/absence of those specific ids
//! (never on a full-set count), exactly as `teams_e2e` asserts on specific agents.
#![allow(non_snake_case)]

use spendwall_auth::Role;
use spendwall_integration::TestDaemon;

/// A minimal rolling cap with an explicit `team_id` (None = global/unassigned),
/// written straight to caps.toml the same way the panel's `upsert_cap` does.
fn cap(id: &str, limit: i64, team_id: Option<i64>) -> spendwall_policy::types::Cap {
    spendwall_policy::types::Cap {
        id: spendwall_core::CapId::parse(id).unwrap(),
        scope: spendwall_core::ScopePredicate::default(),
        period: spendwall_policy::types::Period(std::time::Duration::from_secs(86_400)),
        limit_cents: limit,
        action: spendwall_core::Action::Block,
        alert_channels: vec![],
        reset: spendwall_policy::types::BudgetReset::Rolling,
        team_id,
    }
}

/// Seed a cap directly into the harness caps.toml (the panel reads this path).
fn seed_cap(d: &TestDaemon, c: &spendwall_policy::types::Cap) {
    spendwall_policy::caps_write::upsert_cap(&d.state.caps_path, c).unwrap();
}

/// Build a session client for a freshly-created user of `role`, optionally a
/// member of `team_id`. Mirrors `teams_e2e::client`.
async fn client(d: &TestDaemon, username: &str, role: Role, team_id: Option<i64>) -> reqwest::Client {
    let user = d.state.users.create(username, "password_password", role).await.unwrap();
    if let Some(t) = team_id {
        d.state.teams.add_member(t, user.id).await.unwrap();
    }
    let sess = d.state.sessions.create(user.id).await.unwrap();
    let signed = spendwall_auth::cookie::sign(&sess.id, &d.state.session_secret);
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::COOKIE, format!("spendwall_session={signed}").parse().unwrap());
    reqwest::Client::builder().default_headers(headers).build().unwrap()
}

async fn get_json(c: &reqwest::Client, url: String) -> serde_json::Value {
    c.get(url).send().await.unwrap().json().await.unwrap()
}

/// Fetch a CSRF token (mirrors teams_e2e/rbac_e2e).
async fn csrf(c: &reqwest::Client, base: &str) -> String {
    let v: serde_json::Value =
        c.get(format!("{base}/api/auth/check")).send().await.unwrap().json().await.unwrap();
    v["csrf_token"].as_str().unwrap().to_string()
}

/// The cap ids visible in `GET /api/caps` for this client.
async fn listed_cap_ids(c: &reqwest::Client, base: &str) -> Vec<String> {
    let v = get_json(c, format!("{base}/api/caps")).await;
    v["rows"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
}

/// The cap ids present in `GET /api/forecast` for this client.
async fn forecast_cap_ids(c: &reqwest::Client, base: &str) -> Vec<String> {
    let v = get_json(c, format!("{base}/api/forecast")).await;
    v["rows"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
}

// ── VISIBILITY: GET /api/caps ────────────────────────────────────────────────

/// A team-A non-admin's caps listing contains the team-A cap and EXCLUDES the
/// team-B cap and the global (`team_id=None`) cap; admin sees all three.
#[tokio::test]
async fn caps_teams_e2e__list_excludes_other_teams_and_global() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    seed_cap(&d, &cap("list_capA", 100, Some(team_a.id)));
    seed_cap(&d, &cap("list_capB", 200, Some(team_b.id)));
    seed_cap(&d, &cap("list_capG", 400, None));
    let base = d.base_url();

    // member (and viewer) of team A: only the team-A cap.
    for (name, role) in [("list_member", Role::Member), ("list_viewer", Role::Viewer)] {
        let u = client(&d, name, role, Some(team_a.id)).await;
        let ids = listed_cap_ids(&u, &base).await;
        assert!(ids.contains(&"list_capA".to_string()), "{name} must see their team-A cap");
        assert!(!ids.contains(&"list_capB".to_string()), "{name} must NOT see team-B cap");
        assert!(!ids.contains(&"list_capG".to_string()), "{name} must NOT see global cap");
    }

    // admin: all three, including the global one.
    let admin = client(&d, "list_admin", Role::Admin, None).await;
    let ids = listed_cap_ids(&admin, &base).await;
    assert!(ids.contains(&"list_capA".to_string()));
    assert!(ids.contains(&"list_capB".to_string()));
    assert!(ids.contains(&"list_capG".to_string()), "admin must see the global cap");
    d.shutdown().await;
}

// ── VISIBILITY: GET /api/forecast ────────────────────────────────────────────

/// The forecast (derived from the policy snapshot, filtered by caps.toml team) is
/// scoped the same way: a team-A member sees the team-A cap's forecast row and
/// NOT team-B / global rows; admin sees all.
#[tokio::test]
async fn caps_teams_e2e__forecast_excludes_other_teams_and_global() {
    // The forecast row set comes from the policy SNAPSHOT, so seed the caps into
    // the policy engine here; the team-visibility FILTER reads caps.toml, so we
    // mirror them on disk with team ids below.
    let opts = spendwall_integration::DaemonOpts {
        caps: vec![cap("fc_capA", 100, None), cap("fc_capB", 200, None), cap("fc_capG", 400, None)],
        ..Default::default()
    };
    let d = TestDaemon::start_with(opts).await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    // On-disk caps carry the team_id used for the forecast visibility filter.
    seed_cap(&d, &cap("fc_capA", 100, Some(team_a.id)));
    seed_cap(&d, &cap("fc_capB", 200, Some(team_b.id)));
    seed_cap(&d, &cap("fc_capG", 400, None));
    let base = d.base_url();

    let member = client(&d, "fc_member", Role::Member, Some(team_a.id)).await;
    let ids = forecast_cap_ids(&member, &base).await;
    assert!(ids.contains(&"fc_capA".to_string()), "member must see their team-A forecast row");
    assert!(!ids.contains(&"fc_capB".to_string()), "member must NOT see team-B forecast row");
    assert!(!ids.contains(&"fc_capG".to_string()), "member must NOT see global forecast row");

    let admin = client(&d, "fc_admin", Role::Admin, None).await;
    let aids = forecast_cap_ids(&admin, &base).await;
    assert!(aids.contains(&"fc_capA".to_string()));
    assert!(aids.contains(&"fc_capB".to_string()));
    assert!(aids.contains(&"fc_capG".to_string()), "admin must see the global forecast row");
    d.shutdown().await;
}

// ── MANAGEMENT: a member may CRUD only their own team's caps ──────────────────

/// A team-A member can create, replace, and delete a team-A cap (all 200).
#[tokio::test]
async fn caps_teams_e2e__member_can_crud_own_team_cap() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let base = d.base_url();
    let member = client(&d, "crud_member", Role::Member, Some(team_a.id)).await;
    let token = csrf(&member, &base).await;

    // Create a team-A cap.
    let create = member
        .post(format!("{base}/api/caps"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({
            "id": "crud_capA", "period": "1d", "limit_cents": 100,
            "action": "block", "team_id": team_a.id,
        }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(create, 200, "member must create a cap in their own team");

    // Replace (same id, still team-A): allowed.
    let replace = member
        .post(format!("{base}/api/caps"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({
            "id": "crud_capA", "period": "1d", "limit_cents": 999,
            "action": "alert", "team_id": team_a.id,
        }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(replace, 200, "member must replace their own team's cap");

    // Delete: allowed.
    let delete = member
        .delete(format!("{base}/api/caps/crud_capA"))
        .header("x-csrf-token", &token)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(delete, 200, "member must delete their own team's cap");
    d.shutdown().await;
}

/// A team-A member is blocked (403) from creating a cap scoped to team B, from
/// creating a global (`team_id` omitted) cap, and from deleting/replacing a
/// team-B cap that already exists on disk.
#[tokio::test]
async fn caps_teams_e2e__member_cannot_mutate_other_teams_or_global_caps() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    let base = d.base_url();
    // A pre-existing team-B cap and a pre-existing global cap on disk.
    seed_cap(&d, &cap("mut_capB", 200, Some(team_b.id)));
    seed_cap(&d, &cap("mut_capG", 400, None));

    let member = client(&d, "mut_member", Role::Member, Some(team_a.id)).await;
    let token = csrf(&member, &base).await;

    // Create scoped to team B → 403.
    let create_b = member
        .post(format!("{base}/api/caps"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({
            "id": "mut_sneakyB", "period": "1d", "limit_cents": 100,
            "action": "block", "team_id": team_b.id,
        }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(create_b, 403, "member must NOT create a cap in another team");

    // Create with NO team_id (global/unassigned, admin-only) → 403.
    let create_global = member
        .post(format!("{base}/api/caps"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({
            "id": "mut_sneakyG", "period": "1d", "limit_cents": 100, "action": "block",
        }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(create_global, 403, "member must NOT create a global/unassigned cap");

    // Replace an EXISTING team-B cap (even if the body claims team A) → 403,
    // because the member doesn't own the existing cap's team.
    let replace_b = member
        .post(format!("{base}/api/caps"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({
            "id": "mut_capB", "period": "1d", "limit_cents": 1,
            "action": "block", "team_id": team_a.id,
        }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(replace_b, 403, "member must NOT hijack another team's existing cap");

    // Replace an EXISTING global cap (claiming it for team A) → 403: a member
    // must not be able to SEIZE a global/admin-only cap by reusing its id.
    let seize_global = member
        .post(format!("{base}/api/caps"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({
            "id": "mut_capG", "period": "1d", "limit_cents": 1,
            "action": "block", "team_id": team_a.id,
        }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(seize_global, 403, "member must NOT seize a global cap by reusing its id");

    // Delete a team-B cap → 403.
    let delete_b = member
        .delete(format!("{base}/api/caps/mut_capB"))
        .header("x-csrf-token", &token)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(delete_b, 403, "member must NOT delete another team's cap");

    // Delete the global cap → 403.
    let delete_g = member
        .delete(format!("{base}/api/caps/mut_capG"))
        .header("x-csrf-token", &token)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(delete_g, 403, "member must NOT delete a global cap");
    d.shutdown().await;
}
