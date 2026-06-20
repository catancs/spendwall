// Tier 2 Phase 1 — RBAC core integration tests.
//
// Proves the global-role gate on the panel control-plane mutations (spec §4):
//   - viewer  → 403 on EVERY gated mutation
//   - member  → 403 on admin-only mutations, allowed on member mutations
//   - admin   → all gated mutations allowed
//
// Each role's requests are driven through the full panel router (session +
// CSRF + access middleware) against a live `TestDaemon`, so we exercise the
// real `require_session` → `ResolvedSessionUser` → `authz` path, not a unit
// stub. We assert on the *gate* (403 vs not-403): a non-403 status proves the
// role passed the authz check even if the downstream write 400/404/500s on
// payload/env specifics (the gate is what RBAC owns).
#![allow(non_snake_case)]

use spendwall_auth::Role;
use spendwall_integration::TestDaemon;

/// A reqwest client with a session cookie for a freshly-created user of `role`.
/// Mints the user directly in the store, creates a session, and signs the
/// cookie exactly the way the daemon does (mirrors `auth_e2e` logout test).
async fn client_for_role(d: &TestDaemon, username: &str, role: Role) -> reqwest::Client {
    let user = d.state.users.create(username, "password_password", role).await.unwrap();
    let sess = d.state.sessions.create(user.id).await.unwrap();
    let signed = spendwall_auth::cookie::sign(&sess.id, &d.state.session_secret);
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::COOKIE,
        format!("spendwall_session={signed}").parse().unwrap(),
    );
    reqwest::Client::builder().default_headers(headers).build().unwrap()
}

/// Fetch a fresh CSRF token (the panel issues one on `/api/auth/check`). CSRF is
/// enforced on every mutation, so each POST/PUT/DELETE must carry one.
async fn csrf(client: &reqwest::Client, base: &str) -> String {
    let v: serde_json::Value =
        client.get(format!("{base}/api/auth/check")).send().await.unwrap().json().await.unwrap();
    v["csrf_token"].as_str().unwrap().to_string()
}

/// All gated mutations as (method, path, json-body). The body is valid enough to
/// pass through the handler when the role is authorized; we only assert on the
/// authz gate (403 vs not-403), so an unrelated 4xx/5xx downstream is fine.
enum M {
    Post,
    Put,
    Delete,
}

struct Mutation {
    method: M,
    path: &'static str,
    body: serde_json::Value,
}

fn admin_only_mutations() -> Vec<Mutation> {
    vec![
        Mutation {
            method: M::Post,
            path: "/api/kill_switch",
            body: serde_json::json!({ "scope": "global", "on": true, "reason": "test" }),
        },
        Mutation {
            method: M::Put,
            path: "/api/config/alerts",
            body: serde_json::json!({}),
        },
        Mutation { method: M::Post, path: "/api/alerts/test", body: serde_json::json!({}) },
    ]
}

fn member_mutations() -> Vec<Mutation> {
    vec![
        Mutation {
            method: M::Post,
            path: "/api/caps",
            body: serde_json::json!({
                "id": "rbac_test_cap",
                "period": "daily",
                "limit_cents": 1000,
                "action": "block"
            }),
        },
        Mutation {
            method: M::Delete,
            path: "/api/caps/rbac_test_cap",
            body: serde_json::json!({}),
        },
        Mutation {
            method: M::Post,
            path: "/api/keys",
            body: serde_json::json!({ "id": "rbac_test_key" }),
        },
        Mutation {
            method: M::Delete,
            path: "/api/keys/rbac_test_key",
            body: serde_json::json!({}),
        },
        Mutation {
            method: M::Put,
            path: "/api/labels",
            body: serde_json::json!({ "openai": "OpenAI" }),
        },
    ]
}

async fn send(client: &reqwest::Client, base: &str, m: &Mutation, token: &str) -> u16 {
    let url = format!("{base}{}", m.path);
    let req = match m.method {
        M::Post => client.post(&url),
        M::Put => client.put(&url),
        M::Delete => client.delete(&url),
    };
    req.header("x-csrf-token", token).json(&m.body).send().await.unwrap().status().as_u16()
}

/// viewer is blocked (403) on EVERY gated mutation — admin-only AND member.
#[tokio::test]
async fn rbac_e2e__viewer_forbidden_on_every_mutation() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();
    let client = client_for_role(&d, "viewer_user", Role::Viewer).await;
    let token = csrf(&client, &base).await;

    for m in admin_only_mutations().into_iter().chain(member_mutations()) {
        let status = send(&client, &base, &m, &token).await;
        assert_eq!(status, 403, "viewer must be 403 on {}", m.path);
    }
    d.shutdown().await;
}

/// member is blocked (403) on admin-only mutations but allowed (not 403) on the
/// member-tier mutations.
///
/// Tier 2 Phase 2A tightened member key-mgmt to be team-scoped: a member may
/// only mint a key scoped to one of THEIR teams (a NULL-team key is admin-only).
/// So we put the member in a team and scope the test key to it; caps/labels stay
/// team-agnostic (file-backed, member-or-admin), so those keep the old shape.
#[tokio::test]
async fn rbac_e2e__member_blocked_on_admin_allowed_on_member() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();
    // Create the member, then a team, then make them a member of it.
    let user = d.state.users.create("member_user", "password_password", Role::Member).await.unwrap();
    let team = d.state.teams.create_team("member-team").await.unwrap();
    d.state.teams.add_member(team.id, user.id).await.unwrap();
    let sess = d.state.sessions.create(user.id).await.unwrap();
    let signed = spendwall_auth::cookie::sign(&sess.id, &d.state.session_secret);
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::COOKIE, format!("spendwall_session={signed}").parse().unwrap());
    let client = reqwest::Client::builder().default_headers(headers).build().unwrap();
    let token = csrf(&client, &base).await;

    for m in admin_only_mutations() {
        let status = send(&client, &base, &m, &token).await;
        assert_eq!(status, 403, "member must be 403 on admin-only {}", m.path);
    }
    // Caps are now team-scoped (Tier 2): the DELETE /api/caps/{id} only succeeds
    // when the target cap is owned by one of the member's teams, so seed a
    // team-owned cap on disk first (mirrors the team_id on the keys mutation).
    spendwall_policy::caps_write::upsert_cap(
        &d.state.caps_path,
        &spendwall_policy::types::Cap {
            id: spendwall_core::CapId::parse("rbac_test_cap").unwrap(),
            scope: Default::default(),
            period: spendwall_policy::types::Period(std::time::Duration::from_secs(86_400)),
            limit_cents: 1000,
            action: spendwall_core::Action::Block,
            alert_channels: vec![],
            reset: spendwall_policy::types::BudgetReset::Rolling,
            team_id: Some(team.id),
        },
    )
    .unwrap();
    // Member-tier mutations, with the key + cap scoped to the member's team.
    for m in member_mutations_for_team(team.id) {
        let status = send(&client, &base, &m, &token).await;
        assert_ne!(status, 403, "member must NOT be 403 on member-tier {}", m.path);
    }
    d.shutdown().await;
}

/// Member-tier mutations with the virtual key + cap scoped to `team_id`. Keys
/// gained `team_id` in Phase 2A; caps in Tier 2 — a member can only manage a cap
/// in one of their own teams, so the create body must carry their team (and the
/// period must be a valid humantime like `1d`, not `daily`, so it's a clean 200).
fn member_mutations_for_team(team_id: i64) -> Vec<Mutation> {
    member_mutations()
        .into_iter()
        .map(|mut m| {
            if m.path == "/api/keys" {
                m.body = serde_json::json!({ "id": "rbac_test_key", "team_id": team_id });
            }
            if m.path == "/api/caps" {
                m.body = serde_json::json!({
                    "id": "rbac_test_cap", "period": "1d", "limit_cents": 1000,
                    "action": "block", "team_id": team_id,
                });
            }
            m
        })
        .collect()
}

/// admin is allowed (not 403) on every gated mutation.
#[tokio::test]
async fn rbac_e2e__admin_allowed_on_every_mutation() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();
    let client = client_for_role(&d, "admin_user", Role::Admin).await;
    let token = csrf(&client, &base).await;

    for m in admin_only_mutations().into_iter().chain(member_mutations()) {
        let status = send(&client, &base, &m, &token).await;
        assert_ne!(status, 403, "admin must NOT be 403 on {}", m.path);
    }
    d.shutdown().await;
}

/// Reads stay open to any session role, including viewer (spec §4).
#[tokio::test]
async fn rbac_e2e__viewer_can_read() {
    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();
    let client = client_for_role(&d, "viewer_reader", Role::Viewer).await;

    let status = client
        .get(format!("{base}/api/spend/period_total?since_minutes=60"))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 200, "viewer must be able to read spend analytics");
    d.shutdown().await;
}

/// approvals/{id}/resolve is member-or-admin: viewer 403, member ok.
#[tokio::test]
async fn rbac_e2e__resolve_approval_gate() {
    use chrono::{Duration, Utc};
    use spendwall_audit::approvals::{insert_pending, ApprovalRow};

    let d = TestDaemon::start().await.unwrap();
    let base = d.base_url();

    // Seed two pending approvals so each role acts on its own row.
    for id in ["rbac_appr_viewer", "rbac_appr_member"] {
        let row = ApprovalRow {
            id: id.into(),
            created_at: Utc::now(),
            agent_id: "agent-1".into(),
            requested_action: "openai/gpt-4o".into(),
            estimated_cost_cents: 100,
            justification: None,
            scope_predicate_json: "{}".into(),
            ttl_seconds: 300,
            expires_at: Utc::now() + Duration::seconds(300),
            valid_for_seconds: 600,
        };
        insert_pending(&d.pool, &row).await.unwrap();
    }

    // Viewer → 403.
    let viewer = client_for_role(&d, "appr_viewer", Role::Viewer).await;
    let vt = csrf(&viewer, &base).await;
    let vs = viewer
        .post(format!("{base}/api/approvals/rbac_appr_viewer/resolve"))
        .header("x-csrf-token", vt)
        .json(&serde_json::json!({ "action": "granted" }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(vs, 403, "viewer must not resolve approvals");

    // Member → allowed (200), but ONLY for an approval whose agent is in their
    // team (Tier 2 Phase 2A team-scoping). Create the member, a team, add them,
    // and assign agent-1 (the approval's agent) to that team.
    let m_user = d.state.users.create("appr_member", "password_password", Role::Member).await.unwrap();
    let team = d.state.teams.create_team("appr-team").await.unwrap();
    d.state.teams.add_member(team.id, m_user.id).await.unwrap();
    d.state.teams.assign_agent("agent-1", team.id).await.unwrap();
    let sess = d.state.sessions.create(m_user.id).await.unwrap();
    let signed = spendwall_auth::cookie::sign(&sess.id, &d.state.session_secret);
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::COOKIE, format!("spendwall_session={signed}").parse().unwrap());
    let member = reqwest::Client::builder().default_headers(headers).build().unwrap();
    let mt = csrf(&member, &base).await;
    let ms = member
        .post(format!("{base}/api/approvals/rbac_appr_member/resolve"))
        .header("x-csrf-token", mt)
        .json(&serde_json::json!({ "action": "granted" }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(ms, 200, "member must be able to resolve approvals for their team's agent");

    d.shutdown().await;
}
