//! Tier 2 Phase 2A — TEAMS confidentiality (adversarial non-leakage, spec §6.3).
//!
//! These are the confidentiality-critical tests. They prove that a member/viewer
//! scoped to team A receives ZERO rows/events attributable to team B across
//! EVERY panel read surface, that an unassigned (`team_id IS NULL`) row is
//! visible ONLY to admin, and that a member cannot MUTATE another team's
//! resources (403). The whole point of the milestone hinges on these passing.
//!
//! Setup (shared by most tests): three spend rows are seeded directly into the
//! audit DB — one for team A, one for team B, one unassigned (NULL) — each with
//! distinct agent / model / provider / app / key so every breakdown can tell
//! them apart. A team-A member and team-A viewer must see only the team-A row.
#![allow(non_snake_case)]

use chrono::Utc;
use spendwall_auth::Role;
use spendwall_integration::TestDaemon;

/// Insert one spend_events row with an explicit `team_id` (NULL when `None`).
/// Distinct columns per team so each analytics breakdown is distinguishable.
#[allow(clippy::too_many_arguments)]
async fn seed(
    pool: &sqlx::SqlitePool,
    agent: &str,
    provider: &str,
    model: &str,
    app: &str,
    key_id: &str,
    cents: i64,
    decision: &str,
    outcome: &str,
    team_id: Option<i64>,
) {
    let id = uuid::Uuid::now_v7().to_string();
    let tags = format!(r#"{{"key_id":"{key_id}"}}"#);
    sqlx::query(
        "INSERT INTO spend_events
            (id, ts, agent_id, provider, model, source, input_tokens, output_tokens,
             estimated_cost_cents, actual_cost_cents, decision, binding_caps, tags,
             request_id, upstream_status, duration_ms, outcome, peer_app, ttft_ms,
             team_id, schema_version)
         VALUES (?, ?, ?, ?, ?, 'proxy', 1, 1, ?, ?, ?, '[]', ?, NULL, 200, 5, ?, ?, 7, ?, 1)",
    )
    .bind(id)
    .bind(Utc::now().to_rfc3339())
    .bind(agent)
    .bind(provider)
    .bind(model)
    .bind(cents)
    .bind(cents)
    .bind(decision)
    .bind(tags)
    .bind(outcome)
    .bind(app)
    .bind(team_id)
    .execute(pool)
    .await
    .unwrap();
}

/// Seed the canonical A / B / NULL trio of SUCCESSFUL spends (so the
/// `outcome='success'` analytics see them). Returns `team_a_id`. Tests that
/// need blocked/non-allowed rows (recent, outcomes) seed their own.
async fn seed_three_teams(d: &TestDaemon) -> i64 {
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    // Team A row (the only one a team-A non-admin may see).
    seed(&d.pool, "agentA", "openai", "gpt-4o", "AppA", "keyA", 100, "allowed", "success", Some(team_a.id))
        .await;
    // Team B row (must be invisible to team A).
    seed(
        &d.pool,
        "agentB",
        "anthropic",
        "claude",
        "AppB",
        "keyB",
        200,
        "allowed",
        "success",
        Some(team_b.id),
    )
    .await;
    // Unassigned row (admin-only).
    seed(&d.pool, "agentN", "google", "gemini", "AppN", "keyN", 400, "allowed", "success", None).await;
    team_a.id
}

/// Build a session client for a freshly-created user of `role`, optionally a
/// member of `team_id`.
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

async fn get_text(c: &reqwest::Client, url: String) -> String {
    c.get(url).send().await.unwrap().text().await.unwrap()
}

/// Fetch a CSRF token (mirrors rbac_e2e).
async fn csrf(c: &reqwest::Client, base: &str) -> String {
    let v: serde_json::Value =
        c.get(format!("{base}/api/auth/check")).send().await.unwrap().json().await.unwrap();
    v["csrf_token"].as_str().unwrap().to_string()
}

// ── one assertion per read surface: team A non-admin sees ONLY team A ─────────

/// period_total: team A member sees only their 100c, NOT team B's 200c nor the
/// 400c unassigned row (so 100, not 700).
#[tokio::test]
async fn teams_e2e__period_total_excludes_other_teams_and_null() {
    let d = TestDaemon::start().await.unwrap();
    let a = seed_three_teams(&d).await;
    let base = d.base_url();

    let member = client(&d, "a_member_pt", Role::Member, Some(a)).await;
    let v = get_json(&member, format!("{base}/api/spend/period_total?since_minutes=60")).await;
    assert_eq!(v["total_cents"].as_i64().unwrap(), 100, "member must see ONLY team A's spend");

    // Admin sees everything (100 + 200 + 400 = 700), including the NULL row.
    let admin = client(&d, "admin_pt", Role::Admin, None).await;
    let va = get_json(&admin, format!("{base}/api/spend/period_total?since_minutes=60")).await;
    assert_eq!(va["total_cents"].as_i64().unwrap(), 700, "admin must see all spend incl. unassigned");
    d.shutdown().await;
}

/// per_agent: team A member sees only agentA, never agentB or agentN.
#[tokio::test]
async fn teams_e2e__per_agent_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let a = seed_three_teams(&d).await;
    let base = d.base_url();
    let member = client(&d, "a_member_pa", Role::Member, Some(a)).await;
    let v = get_json(&member, format!("{base}/api/spend/per_agent?since_minutes=60")).await;
    let agents: Vec<&str> =
        v["rows"].as_array().unwrap().iter().map(|r| r["agent_id"].as_str().unwrap()).collect();
    assert_eq!(agents, vec!["agentA"], "member must see only their team's agent");
    d.shutdown().await;
}

/// recent (non-allowed): three BLOCKED rows, one per team; member sees only
/// agentA's, never team B's or the unassigned one.
#[tokio::test]
async fn teams_e2e__recent_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    seed(
        &d.pool,
        "agentA",
        "openai",
        "gpt-4o",
        "AppA",
        "keyA",
        100,
        "blocked",
        "cap_blocked",
        Some(team_a.id),
    )
    .await;
    seed(
        &d.pool,
        "agentB",
        "anthropic",
        "claude",
        "AppB",
        "keyB",
        200,
        "blocked",
        "cap_blocked",
        Some(team_b.id),
    )
    .await;
    seed(&d.pool, "agentN", "google", "gemini", "AppN", "keyN", 400, "blocked", "cap_blocked", None).await;
    let base = d.base_url();
    let member = client(&d, "a_member_rc", Role::Member, Some(team_a.id)).await;
    let v = get_json(&member, format!("{base}/api/spend/recent?since_minutes=60")).await;
    let agents: Vec<&str> =
        v["rows"].as_array().unwrap().iter().map(|r| r["agent_id"].as_str().unwrap()).collect();
    assert_eq!(agents, vec!["agentA"], "member must see only their team's blocked events");
    d.shutdown().await;
}

/// per_app: member sees only AppA bucket, never AppB / AppN.
#[tokio::test]
async fn teams_e2e__per_app_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let a = seed_three_teams(&d).await;
    let base = d.base_url();
    let member = client(&d, "a_member_ap", Role::Member, Some(a)).await;
    let v = get_json(&member, format!("{base}/api/spend/per_app?since_minutes=60")).await;
    let apps: Vec<&str> = v["rows"].as_array().unwrap().iter().map(|r| r["app"].as_str().unwrap()).collect();
    // per_app only counts outcome='success'; our rows are cap_blocked, so the
    // member's view is empty (and crucially never contains AppB/AppN).
    assert!(!apps.contains(&"AppB"), "member must not see team B's app");
    assert!(!apps.contains(&"AppN"), "member must not see unassigned app");
    d.shutdown().await;
}

/// series: success-only; assert no leakage by switching the seed to success and
/// checking the member's total equals only team A.
#[tokio::test]
async fn teams_e2e__series_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    seed(&d.pool, "agentA", "openai", "gpt-4o", "AppA", "keyA", 100, "allowed", "success", Some(team_a.id))
        .await;
    seed(
        &d.pool,
        "agentB",
        "anthropic",
        "claude",
        "AppB",
        "keyB",
        200,
        "allowed",
        "success",
        Some(team_b.id),
    )
    .await;
    seed(&d.pool, "agentN", "google", "gemini", "AppN", "keyN", 400, "allowed", "success", None).await;
    let base = d.base_url();
    let member = client(&d, "a_member_se", Role::Member, Some(team_a.id)).await;
    let v = get_json(&member, format!("{base}/api/spend/series?since_minutes=60")).await;
    let sum: i64 = v["rows"].as_array().unwrap().iter().map(|r| r["cost_cents"].as_i64().unwrap()).sum();
    assert_eq!(sum, 100, "member's series must sum to ONLY team A's success spend");
    d.shutdown().await;
}

/// by_model: member sees only gpt-4o, never claude / gemini.
#[tokio::test]
async fn teams_e2e__by_model_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    seed(&d.pool, "agentA", "openai", "gpt-4o", "AppA", "keyA", 100, "allowed", "success", Some(team_a.id))
        .await;
    seed(
        &d.pool,
        "agentB",
        "anthropic",
        "claude",
        "AppB",
        "keyB",
        200,
        "allowed",
        "success",
        Some(team_b.id),
    )
    .await;
    seed(&d.pool, "agentN", "google", "gemini", "AppN", "keyN", 400, "allowed", "success", None).await;
    let base = d.base_url();
    let member = client(&d, "a_member_bm", Role::Member, Some(team_a.id)).await;
    let v = get_json(&member, format!("{base}/api/spend/by_model?since_minutes=60")).await;
    let models: Vec<&str> =
        v["rows"].as_array().unwrap().iter().map(|r| r["model"].as_str().unwrap()).collect();
    assert_eq!(models, vec!["gpt-4o"], "member must see only their team's model");
    d.shutdown().await;
}

/// by_provider: member sees only openai, never anthropic / google.
#[tokio::test]
async fn teams_e2e__by_provider_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    seed(&d.pool, "agentA", "openai", "gpt-4o", "AppA", "keyA", 100, "allowed", "success", Some(team_a.id))
        .await;
    seed(
        &d.pool,
        "agentB",
        "anthropic",
        "claude",
        "AppB",
        "keyB",
        200,
        "allowed",
        "success",
        Some(team_b.id),
    )
    .await;
    seed(&d.pool, "agentN", "google", "gemini", "AppN", "keyN", 400, "allowed", "success", None).await;
    let base = d.base_url();
    let member = client(&d, "a_member_bp", Role::Member, Some(team_a.id)).await;
    let v = get_json(&member, format!("{base}/api/spend/by_provider?since_minutes=60")).await;
    let provs: Vec<&str> =
        v["rows"].as_array().unwrap().iter().map(|r| r["provider"].as_str().unwrap()).collect();
    assert_eq!(provs, vec!["openai"], "member must see only their team's provider");
    d.shutdown().await;
}

/// by_key: member sees only keyA, never keyB / keyN.
#[tokio::test]
async fn teams_e2e__by_key_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    seed(&d.pool, "agentA", "openai", "gpt-4o", "AppA", "keyA", 100, "allowed", "success", Some(team_a.id))
        .await;
    seed(
        &d.pool,
        "agentB",
        "anthropic",
        "claude",
        "AppB",
        "keyB",
        200,
        "allowed",
        "success",
        Some(team_b.id),
    )
    .await;
    seed(&d.pool, "agentN", "google", "gemini", "AppN", "keyN", 400, "allowed", "success", None).await;
    let base = d.base_url();
    let member = client(&d, "a_member_bk", Role::Member, Some(team_a.id)).await;
    let v = get_json(&member, format!("{base}/api/spend/by_key?since_minutes=60")).await;
    let keys: Vec<&str> =
        v["rows"].as_array().unwrap().iter().map(|r| r["key_id"].as_str().unwrap()).collect();
    assert_eq!(keys, vec!["keyA"], "member must see only their team's key");
    d.shutdown().await;
}

/// outcomes: the error-rate denominator (total) and blocked count must reflect
/// ONLY team A's rows. Three BLOCKED rows, one per team.
#[tokio::test]
async fn teams_e2e__outcomes_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    seed(
        &d.pool,
        "agentA",
        "openai",
        "gpt-4o",
        "AppA",
        "keyA",
        100,
        "blocked",
        "cap_blocked",
        Some(team_a.id),
    )
    .await;
    seed(
        &d.pool,
        "agentB",
        "anthropic",
        "claude",
        "AppB",
        "keyB",
        200,
        "blocked",
        "cap_blocked",
        Some(team_b.id),
    )
    .await;
    seed(&d.pool, "agentN", "google", "gemini", "AppN", "keyN", 400, "blocked", "cap_blocked", None).await;
    let base = d.base_url();
    let member = client(&d, "a_member_oc", Role::Member, Some(team_a.id)).await;
    let v = get_json(&member, format!("{base}/api/spend/outcomes?since_minutes=60")).await;
    assert_eq!(v["total"].as_i64().unwrap(), 1, "member's outcome total must count ONLY team A");
    assert_eq!(v["blocked"].as_i64().unwrap(), 1, "member's blocked count must be ONLY team A");
    // Admin sees all three.
    let admin = client(&d, "admin_oc", Role::Admin, None).await;
    let va = get_json(&admin, format!("{base}/api/spend/outcomes?since_minutes=60")).await;
    assert_eq!(va["total"].as_i64().unwrap(), 3, "admin's outcome total must count all teams");
    d.shutdown().await;
}

/// latency: percentiles drawn ONLY from team A's sample (count == 1 for member).
#[tokio::test]
async fn teams_e2e__latency_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let a = seed_three_teams(&d).await;
    let base = d.base_url();
    let member = client(&d, "a_member_la", Role::Member, Some(a)).await;
    let v = get_json(&member, format!("{base}/api/spend/latency?since_minutes=60")).await;
    assert_eq!(v["total_count"].as_i64().unwrap(), 1, "member's latency sample must be ONLY team A");
    let admin = client(&d, "admin_la", Role::Admin, None).await;
    let va = get_json(&admin, format!("{base}/api/spend/latency?since_minutes=60")).await;
    assert_eq!(va["total_count"].as_i64().unwrap(), 3, "admin's latency sample must be all teams");
    d.shutdown().await;
}

/// events: drill-down rows scoped; member sees only agentA's event.
#[tokio::test]
async fn teams_e2e__events_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let a = seed_three_teams(&d).await;
    let base = d.base_url();
    let member = client(&d, "a_member_ev", Role::Member, Some(a)).await;
    let v = get_json(&member, format!("{base}/api/spend/events?since_minutes=60")).await;
    let agents: Vec<&str> =
        v["rows"].as_array().unwrap().iter().map(|r| r["agent_id"].as_str().unwrap()).collect();
    assert_eq!(agents, vec!["agentA"], "member's event drill-down must show only team A");
    d.shutdown().await;
}

/// export.csv: the CSV body must contain agentA and NOT agentB / agentN.
#[tokio::test]
async fn teams_e2e__export_csv_excludes_other_teams() {
    let d = TestDaemon::start().await.unwrap();
    let a = seed_three_teams(&d).await;
    let base = d.base_url();
    let member = client(&d, "a_member_cs", Role::Member, Some(a)).await;
    let body = get_text(&member, format!("{base}/api/spend/export.csv?since_minutes=60")).await;
    assert!(body.contains("agentA"), "member's CSV must contain their team's row");
    assert!(!body.contains("agentB"), "member's CSV must NOT contain team B");
    assert!(!body.contains("agentN"), "member's CSV must NOT contain unassigned");
    // Admin's CSV contains all three.
    let admin = client(&d, "admin_cs", Role::Admin, None).await;
    let abody = get_text(&admin, format!("{base}/api/spend/export.csv?since_minutes=60")).await;
    assert!(
        abody.contains("agentA") && abody.contains("agentB") && abody.contains("agentN"),
        "admin's CSV must contain every team incl. unassigned"
    );
    d.shutdown().await;
}

/// Unassigned (`team_id IS NULL`) rows are visible ONLY to admin: a member with
/// NO matching team for the NULL row never sees agentN; admin does.
#[tokio::test]
async fn teams_e2e__null_team_visible_only_to_admin() {
    let d = TestDaemon::start().await.unwrap();
    let a = seed_three_teams(&d).await;
    let base = d.base_url();
    let viewer = client(&d, "a_viewer_null", Role::Viewer, Some(a)).await;
    let v = get_json(&viewer, format!("{base}/api/spend/per_agent?since_minutes=60")).await;
    let agents: Vec<&str> =
        v["rows"].as_array().unwrap().iter().map(|r| r["agent_id"].as_str().unwrap()).collect();
    assert!(!agents.contains(&"agentN"), "non-admin must NEVER see the unassigned (NULL-team) row");

    let admin = client(&d, "admin_null", Role::Admin, None).await;
    let va = get_json(&admin, format!("{base}/api/spend/per_agent?since_minutes=60")).await;
    let aagents: Vec<&str> =
        va["rows"].as_array().unwrap().iter().map(|r| r["agent_id"].as_str().unwrap()).collect();
    assert!(aagents.contains(&"agentN"), "admin MUST see the unassigned row");
    d.shutdown().await;
}

/// WS stream: a team-A subscriber receives a SpendObserved for an agent in team
/// A but NOT one for an agent assigned to team B (per-subscriber filtering).
#[tokio::test]
async fn teams_e2e__ws_stream_excludes_other_teams() {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    // Assign agents to teams so the WS handler can map event→team.
    d.state.teams.assign_agent("wsA", team_a.id).await.unwrap();
    d.state.teams.assign_agent("wsB", team_b.id).await.unwrap();

    // Team-A member session.
    let user = d.state.users.create("ws_member", "password_password", Role::Member).await.unwrap();
    d.state.teams.add_member(team_a.id, user.id).await.unwrap();
    let sess = d.state.sessions.create(user.id).await.unwrap();
    let signed = spendwall_auth::cookie::sign(&sess.id, &d.state.session_secret);

    // Open the WS with the session cookie. base_url is http://127.0.0.1:port.
    let ws_url = d.base_url().replacen("http://", "ws://", 1) + "/api/events";
    let req = tokio_tungstenite::tungstenite::handshake::client::Request::builder()
        .uri(&ws_url)
        .header("Host", "127.0.0.1")
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", tokio_tungstenite::tungstenite::handshake::client::generate_key())
        .header("Cookie", format!("spendwall_session={signed}"))
        .body(())
        .unwrap();
    let (mut ws, _resp) = tokio_tungstenite::connect_async(req).await.unwrap();

    // Give the upgrade a beat, then broadcast a team-B event followed by a
    // team-A event. The member must receive ONLY the team-A event.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    d.state
        .events
        .send(spendwall_panel::PanelEvent::SpendObserved { agent_id: "wsB".into(), cost_cents: 999 });
    d.state
        .events
        .send(spendwall_panel::PanelEvent::SpendObserved { agent_id: "wsA".into(), cost_cents: 111 });

    // Read the first delivered SpendObserved; it must be wsA (wsB was filtered).
    let mut seen_a = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_millis(500), ws.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                let v: serde_json::Value = serde_json::from_str(&txt).unwrap();
                if v["kind"] == "spend_observed" {
                    assert_ne!(v["agent_id"], "wsB", "member must NOT receive team B's WS event");
                    if v["agent_id"] == "wsA" {
                        seen_a = true;
                        break;
                    }
                }
            }
            Ok(Some(Ok(_))) => {} // heartbeat / other frame
            Ok(Some(Err(_))) | Ok(None) => break,
            Err(_) => {} // read timeout — keep polling until deadline
        }
    }
    assert!(seen_a, "member must receive their own team's WS event");
    d.shutdown().await;
}

// ── mutation isolation: a member cannot mutate another team's resources ───────

/// A team-A member gets 403 trying to revoke a key owned by team B, and 403
/// minting a key scoped to team B (cross-team key mutation blocked).
#[tokio::test]
async fn teams_e2e__member_cannot_mutate_other_teams_keys() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    let base = d.base_url();

    // Seed a key owned by team B directly on disk (the panel reads auth.toml).
    let team_b_key = spendwall_auth::KeyRecord {
        id: "teamB_key".into(),
        token: "swk_teamb".into(),
        scope: Default::default(),
        budget: None,
        created_at: Some(Utc::now()),
        expires_at: None,
        revoked_at: None,
        team_id: Some(team_b.id),
        anonymous: false,
    };
    spendwall_auth::upsert_key(&d.state.auth_path, &team_b_key).unwrap();

    let member = client(&d, "a_member_km", Role::Member, Some(team_a.id)).await;
    let token = csrf(&member, &base).await;

    // Revoke team B's key → 403.
    let revoke = member
        .delete(format!("{base}/api/keys/teamB_key"))
        .header("x-csrf-token", &token)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(revoke, 403, "member must NOT revoke another team's key");

    // Mint a key scoped to team B → 403.
    let mint = member
        .post(format!("{base}/api/keys"))
        .header("x-csrf-token", &token)
        .json(&serde_json::json!({ "id": "sneaky", "team_id": team_b.id }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(mint, 403, "member must NOT mint a key for another team");
    d.shutdown().await;
}

/// A team-A member gets 403 resolving an approval whose agent belongs to team B.
#[tokio::test]
async fn teams_e2e__member_cannot_resolve_other_teams_approval() {
    use chrono::Duration;
    use spendwall_audit::approvals::{insert_pending, ApprovalRow};

    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    // agentB belongs to team B.
    d.state.teams.assign_agent("agentB", team_b.id).await.unwrap();
    let base = d.base_url();

    let row = ApprovalRow {
        id: "teamB_appr".into(),
        created_at: Utc::now(),
        agent_id: "agentB".into(),
        requested_action: "openai/gpt-4o".into(),
        estimated_cost_cents: 100,
        justification: None,
        scope_predicate_json: "{}".into(),
        ttl_seconds: 300,
        expires_at: Utc::now() + Duration::seconds(300),
        valid_for_seconds: 600,
    };
    insert_pending(&d.pool, &row).await.unwrap();

    let member = client(&d, "a_member_am", Role::Member, Some(team_a.id)).await;
    let token = csrf(&member, &base).await;
    let status = member
        .post(format!("{base}/api/approvals/teamB_appr/resolve"))
        .header("x-csrf-token", token)
        .json(&serde_json::json!({ "action": "granted" }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 403, "member must NOT resolve another team's approval");
    d.shutdown().await;
}

/// A team-A member gets 403 stopping (per-agent kill-switch) an agent in team B.
#[tokio::test]
async fn teams_e2e__member_cannot_kill_other_teams_agent() {
    let d = TestDaemon::start().await.unwrap();
    let team_a = d.state.teams.create_team("team-a").await.unwrap();
    let team_b = d.state.teams.create_team("team-b").await.unwrap();
    d.state.teams.assign_agent("agentB", team_b.id).await.unwrap();
    let base = d.base_url();

    let member = client(&d, "a_member_ks", Role::Member, Some(team_a.id)).await;
    let token = csrf(&member, &base).await;
    let status = member
        .post(format!("{base}/api/kill_switch"))
        .header("x-csrf-token", token)
        .json(&serde_json::json!({ "scope": "agent:agentB", "on": true, "reason": "x" }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 403, "member must NOT kill another team's agent");
    d.shutdown().await;
}
