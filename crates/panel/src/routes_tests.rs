// Test names use a `domain__case` convention (double underscore) to make
// nextest filtering on the domain prefix (e.g. `kill_switch`) unambiguous.
#![allow(non_snake_case)]

use crate::server::build_router;
use crate::ws::PanelEvent;
use crate::AppState;
use axum::http::StatusCode;

#[tokio::test]
async fn period_total_returns_zero_on_empty_db() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/period_total?since_minutes=60").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["total_cents"], 0);
}

#[tokio::test]
async fn per_agent_returns_empty_array_on_empty_db() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/per_agent?since_minutes=60&limit=10").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert!(json["rows"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn per_app_returns_empty_array_on_empty_db() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/per_app?since_minutes=60&limit=10").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert!(json["rows"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn series_returns_empty_array_on_empty_db() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/series?since_minutes=1440").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert!(json["rows"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn spend_events_returns_empty_array_on_empty_db() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    // Plain window, then with filters present — both 200 with an empty list.
    for path in [
        "/api/spend/events?since_minutes=60",
        "/api/spend/events?since_minutes=60&agent=a&app=b&tag_key=customer_id&tag_value=acme",
    ] {
        let resp = server.get(path).await;
        resp.assert_status_ok();
        let json = resp.json::<serde_json::Value>();
        assert!(json["rows"].as_array().unwrap().is_empty());
    }
}

/// A spend_events row to seed; non-default fields are set per test. Defaults to
/// a successful, allowed openai/gpt-4 spend with empty tags.
struct SeedEvent {
    id: &'static str,
    agent: &'static str,
    provider: &'static str,
    model: &'static str,
    cost: i64,
    decision: &'static str,
    outcome: &'static str,
    tags: &'static str,
}

impl Default for SeedEvent {
    fn default() -> Self {
        Self {
            id: "e",
            agent: "a",
            provider: "openai",
            model: "gpt-4",
            cost: 0,
            decision: "allowed",
            outcome: "success",
            tags: "{}",
        }
    }
}

/// Insert one `spend_events` row directly via the shared audit pool. Mirrors the
/// column shape the audit writer uses (see `audit::writer::flush`). `tags` is
/// raw JSON so `by_key` can read `tags.key_id`.
async fn seed_event(state: &AppState, e: SeedEvent) {
    sqlx::query(
        "INSERT INTO spend_events
            (id, ts, agent_id, provider, model, source, input_tokens, output_tokens,
             estimated_cost_cents, actual_cost_cents, decision, binding_caps, tags,
             request_id, outcome)
         VALUES (?, ?, ?, ?, ?, 'proxy', 100, 40, ?, ?, ?, '[]', ?, ?, ?)",
    )
    .bind(e.id)
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(e.agent)
    .bind(e.provider)
    .bind(e.model)
    .bind(e.cost)
    .bind(e.cost)
    .bind(e.decision)
    .bind(e.tags)
    .bind(e.id)
    .bind(e.outcome)
    .execute(state.audit.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn by_model_empty_then_aggregates() {
    let state = AppState::for_test().await;
    // Empty DB: 200 with an empty rows array.
    let app = build_router(state.clone());
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/by_model?since_minutes=60&limit=10").await;
    resp.assert_status_ok();
    assert!(resp.json::<serde_json::Value>()["rows"].as_array().unwrap().is_empty());

    // Seed two gpt-4 + one claude-opus success.
    seed_event(&state, SeedEvent { id: "e1", cost: 100, ..Default::default() }).await;
    seed_event(&state, SeedEvent { id: "e2", cost: 200, ..Default::default() }).await;
    seed_event(
        &state,
        SeedEvent { id: "e3", provider: "anthropic", model: "claude-opus", cost: 50, ..Default::default() },
    )
    .await;

    let resp = server.get("/api/spend/by_model?since_minutes=60&limit=10").await;
    resp.assert_status_ok();
    let rows = resp.json::<serde_json::Value>()["rows"].as_array().unwrap().clone();
    let by: std::collections::HashMap<String, i64> = rows
        .iter()
        .map(|r| (r["model"].as_str().unwrap().to_string(), r["cost_cents"].as_i64().unwrap()))
        .collect();
    assert_eq!(by.get("gpt-4"), Some(&300));
    assert_eq!(by.get("claude-opus"), Some(&50));
    // Descending: gpt-4 first.
    assert_eq!(rows[0]["model"], "gpt-4");
}

#[tokio::test]
async fn by_provider_aggregates() {
    let state = AppState::for_test().await;
    seed_event(
        &state,
        SeedEvent { id: "p1", provider: "anthropic", model: "claude-opus", cost: 250, ..Default::default() },
    )
    .await;
    seed_event(
        &state,
        SeedEvent { id: "p2", provider: "anthropic", model: "claude-opus", cost: 50, ..Default::default() },
    )
    .await;
    seed_event(&state, SeedEvent { id: "p3", cost: 100, ..Default::default() }).await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/by_provider?since_minutes=60&limit=10").await;
    resp.assert_status_ok();
    let rows = resp.json::<serde_json::Value>()["rows"].as_array().unwrap().clone();
    assert_eq!(rows[0]["provider"], "anthropic");
    assert_eq!(rows[0]["cost_cents"], 300);
    assert_eq!(rows[1]["provider"], "openai");
    assert_eq!(rows[1]["cost_cents"], 100);
}

#[tokio::test]
async fn by_key_reads_tags_key_id_with_unattributed_bucket() {
    let state = AppState::for_test().await;
    seed_event(
        &state,
        SeedEvent { id: "k1", cost: 100, tags: r#"{"key_id":"ci-bot"}"#, ..Default::default() },
    )
    .await;
    seed_event(
        &state,
        SeedEvent { id: "k2", cost: 40, tags: r#"{"key_id":"ci-bot"}"#, ..Default::default() },
    )
    .await;
    seed_event(&state, SeedEvent { id: "k3", cost: 9, ..Default::default() }).await; // no key_id
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/by_key?since_minutes=60&limit=10").await;
    resp.assert_status_ok();
    let rows = resp.json::<serde_json::Value>()["rows"].as_array().unwrap().clone();
    let by: std::collections::HashMap<String, i64> = rows
        .iter()
        .map(|r| (r["key_id"].as_str().unwrap().to_string(), r["cost_cents"].as_i64().unwrap()))
        .collect();
    assert_eq!(by.get("ci-bot"), Some(&140));
    assert_eq!(by.get("(unattributed)"), Some(&9));
}

#[tokio::test]
async fn outcomes_reports_error_rate_counts() {
    let state = AppState::for_test().await;
    // Empty DB: zeroed object, 200.
    let app = build_router(state.clone());
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/outcomes?since_minutes=60").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["total"], 0);
    assert!(json["failures"].as_array().unwrap().is_empty());

    // 2 successes, 1 blocked, 2 upstream errors.
    seed_event(&state, SeedEvent { id: "o1", cost: 10, ..Default::default() }).await;
    seed_event(&state, SeedEvent { id: "o2", cost: 20, ..Default::default() }).await;
    seed_event(
        &state,
        SeedEvent { id: "o3", decision: "blocked", outcome: "cap_blocked", ..Default::default() },
    )
    .await;
    seed_event(&state, SeedEvent { id: "o4", outcome: "upstream_error", ..Default::default() }).await;
    seed_event(&state, SeedEvent { id: "o5", outcome: "upstream_error", ..Default::default() }).await;

    let resp = server.get("/api/spend/outcomes?since_minutes=60").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["total"], 5);
    assert_eq!(json["success"], 2);
    assert_eq!(json["blocked"], 1);
    let failures = json["failures"].as_array().unwrap();
    // Descending: upstream_error (2) first.
    assert_eq!(failures[0]["outcome"], "upstream_error");
    assert_eq!(failures[0]["count"], 2);
}

/// Insert one `spend_events` row carrying explicit `duration_ms` + `ttft_ms`
/// (the base `seed_event` leaves both NULL). `ttft` is `None` for the
/// non-streaming/buffered shape. Mirrors the audit writer's column order.
async fn seed_latency_row(state: &AppState, id: &str, duration_ms: i64, ttft_ms: Option<i64>) {
    sqlx::query(
        "INSERT INTO spend_events
            (id, ts, agent_id, provider, model, source, input_tokens, output_tokens,
             estimated_cost_cents, actual_cost_cents, decision, binding_caps, tags,
             request_id, outcome, duration_ms, ttft_ms)
         VALUES (?, ?, 'a', 'openai', 'gpt-4', 'proxy', 100, 40, 0, 0,
                 'allowed', '[]', '{}', ?, 'success', ?, ?)",
    )
    .bind(id)
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(id)
    .bind(duration_ms)
    .bind(ttft_ms)
    .execute(state.audit.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn latency_empty_then_reports_percentiles_and_null_ttft() {
    let state = AppState::for_test().await;
    // Empty DB: 200 with a zeroed object (count 0, percentiles null).
    let app = build_router(state.clone());
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/latency?since_minutes=60").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["total_count"], 0);
    assert_eq!(json["ttft_count"], 0);
    assert!(json["total_p50_ms"].is_null());
    assert!(json["ttft_p50_ms"].is_null());

    // 5 rows: duration_ms 10..50; ttft set on the first three, NULL on the rest.
    seed_latency_row(&state, "l1", 10, Some(5)).await;
    seed_latency_row(&state, "l2", 20, Some(10)).await;
    seed_latency_row(&state, "l3", 30, Some(15)).await;
    seed_latency_row(&state, "l4", 40, None).await;
    seed_latency_row(&state, "l5", 50, None).await;

    let resp = server.get("/api/spend/latency?since_minutes=60").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    // total: n=5 over [10,20,30,40,50]; nearest-rank floor(p*(n-1)):
    //   p50 -> idx 2 -> 30; p90 -> idx 3 -> 40; p99 -> idx 3 -> 40.
    assert_eq!(json["total_count"], 5);
    assert_eq!(json["total_p50_ms"], 30);
    assert_eq!(json["total_p90_ms"], 40);
    assert_eq!(json["total_p99_ms"], 40);
    // ttft: only 3 non-NULL rows [5,10,15]; NULL rows excluded from the sample.
    //   p50 -> idx 1 -> 10; p90 -> idx 1 -> 10.
    assert_eq!(json["ttft_count"], 3);
    assert_eq!(json["ttft_p50_ms"], 10);
    assert_eq!(json["ttft_p90_ms"], 10);
}

#[tokio::test]
async fn export_csv_streams_header_and_rows() {
    let state = AppState::for_test().await;
    // A model with a comma forces RFC-4180 quoting in the field.
    seed_event(
        &state,
        SeedEvent { id: "c1", agent: "agent-x", model: "gpt-4,turbo", cost: 123, ..Default::default() },
    )
    .await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/spend/export.csv?since_minutes=60").await;
    resp.assert_status_ok();
    resp.assert_header("content-type", "text/csv; charset=utf-8");
    let text = resp.text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "ts,agent_id,provider,model,decision,outcome,input_tokens,output_tokens,estimated_cost_cents,actual_cost_cents"
    );
    // One data row, with the comma-bearing model quoted.
    assert!(lines[1].contains("agent-x"), "row should carry the agent id: {}", lines[1]);
    assert!(lines[1].contains("\"gpt-4,turbo\""), "comma field must be quoted: {}", lines[1]);
    assert!(lines[1].contains(",123,"), "estimated cost present: {}", lines[1]);
}

#[tokio::test]
async fn kill_switch_get_reports_state() {
    let state = AppState::for_test().await;
    let agent = spendwall_core::AgentId::parse("zed").unwrap();
    let _ = state.kill_switch.token_for(&agent);
    state.kill_switch.cancel(&agent, "x".into());
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/kill_switch").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["global"], false);
    let agents = json["agents"].as_array().unwrap();
    assert!(agents.iter().any(|a| a["agent_id"] == "zed" && a["stopped"] == true));
}

#[tokio::test]
async fn kill_switch__stop_unseen_agent_sticks() {
    // An agent the policy engine never evaluated has no token entry; stopping it
    // from the panel must still register (create-then-cancel), so GET reports it.
    let state = AppState::for_test().await;
    let (server, csrf) = with_csrf(state).await;
    server
        .post("/api/kill_switch")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({"scope": "agent:never-seen", "on": true, "reason": "x"}))
        .await
        .assert_status_ok();
    let resp = server.get("/api/kill_switch").await;
    let json = resp.json::<serde_json::Value>();
    assert!(
        json["agents"].as_array().unwrap().iter().any(|a| a["agent_id"] == "never-seen"),
        "stopped unseen agent should appear in state, got {json}"
    );
}

#[tokio::test]
async fn caps_crud_roundtrip_and_validation() {
    let state = AppState::for_test().await;
    let (server, csrf) = with_csrf(state).await;

    // Empty to start.
    let resp = server.get("/api/caps").await;
    resp.assert_status_ok();
    assert!(resp.json::<serde_json::Value>()["rows"].as_array().unwrap().is_empty());

    // Add a valid cap.
    let resp = server
        .post("/api/caps")
        .add_header("x-csrf-token", csrf.clone())
        .json(&serde_json::json!({
            "id": "daily", "period": "1d", "limit_cents": 5000, "action": "block",
            "scope": { "provider": "anthropic" }
        }))
        .await;
    resp.assert_status_ok();

    let resp = server.get("/api/caps").await;
    let rows = resp.json::<serde_json::Value>()["rows"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "daily");

    // Invalid action → 400, file unchanged.
    let resp = server
        .post("/api/caps")
        .add_header("x-csrf-token", csrf.clone())
        .json(&serde_json::json!({ "id": "x", "period": "1d", "limit_cents": 1, "action": "nope" }))
        .await;
    assert_eq!(resp.status_code(), StatusCode::BAD_REQUEST);

    // Delete.
    let resp = server.delete("/api/caps/daily").add_header("x-csrf-token", csrf).await;
    resp.assert_status_ok();
    let resp = server.get("/api/caps").await;
    assert!(resp.json::<serde_json::Value>()["rows"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn caps_write_requires_csrf() {
    let state = AppState::for_test().await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server
        .post("/api/caps")
        .json(&serde_json::json!({ "id": "x", "period": "1d", "limit_cents": 1, "action": "block" }))
        .await;
    assert_eq!(resp.status_code(), StatusCode::FORBIDDEN);
}

// ── multi-provider gateway (M6 §9) ───────────────────────────────────────────

#[tokio::test]
async fn gateway__get_returns_config_pools_status_and_null_cache_stats() {
    // Default (inert) gateway: empty config, no pools, cache_stats null.
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/gateway").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    // `config` is the serialized GatewayConfig (empty pools/rules by default).
    assert!(json["config"]["pool"].as_array().unwrap().is_empty());
    assert!(json["config"]["rule"].as_array().unwrap().is_empty());
    // `pools_status` is an (empty) array of live pool health.
    assert!(json["pools_status"].as_array().unwrap().is_empty());
    // `cache_stats` is null until a later wave exposes real counters.
    assert!(json["cache_stats"].is_null());
}

#[tokio::test]
async fn gateway__put_valid_config_swaps_persists_0600_and_reflects_in_get() {
    let state = AppState::for_test().await;
    let gateway_path = state.gateway_toml_path.clone();
    let (server, csrf) = with_csrf(state).await;

    // A valid config: one anthropic pool with a member, plus a rule routing to it.
    let body = serde_json::json!({
        "pool": [{
            "name": "anthropic-prod",
            "wire": "anthropic",
            "member": [{ "base_url": "https://api.anthropic.com", "weight": 2 }]
        }],
        "rule": [{ "match": { "model": "claude-*" }, "pool": "anthropic-prod" }]
    });
    let resp = server.put("/api/gateway").add_header("x-csrf-token", csrf).json(&body).await;
    resp.assert_status_ok();
    assert_eq!(resp.json::<serde_json::Value>()["ok"], true);

    // The file was persisted with 0600 perms.
    assert!(gateway_path.exists(), "gateway.toml must be written on a valid PUT");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&gateway_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "gateway.toml must be 0600, got {mode:o}");
    }
    // It reparses as a valid GatewayConfig with our pool.
    let cfg = spendwall_gateway::GatewayConfig::load_from_path(&gateway_path).unwrap();
    assert_eq!(cfg.pools.len(), 1);
    assert_eq!(cfg.pools[0].name, "anthropic-prod");

    // GET now reflects the hot-swapped config + a live pool status row.
    let resp = server.get("/api/gateway").await;
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["config"]["pool"][0]["name"], "anthropic-prod");
    let pools = json["pools_status"].as_array().unwrap();
    assert_eq!(pools.len(), 1);
    assert_eq!(pools[0]["name"], "anthropic-prod");
    assert_eq!(pools[0]["members"][0]["base_url"], "https://api.anthropic.com");
    assert_eq!(pools[0]["members"][0]["weight"], 2);
    // Fresh member -> circuit closed.
    assert_eq!(pools[0]["members"][0]["state"], "closed");
}

#[tokio::test]
async fn gateway__put_invalid_config_returns_400_with_detail_and_does_not_persist() {
    let state = AppState::for_test().await;
    let gateway_path = state.gateway_toml_path.clone();
    let (server, csrf) = with_csrf(state).await;

    // Invalid: a rule references a pool that does not exist (dangling rule.pool).
    let body = serde_json::json!({
        "rule": [{ "match": { "model": "*" }, "pool": "ghost" }]
    });
    let resp = server.put("/api/gateway").add_header("x-csrf-token", csrf).json(&body).await;
    assert_eq!(resp.status_code(), StatusCode::BAD_REQUEST);
    let json = resp.json::<serde_json::Value>();
    // Error body carries a `detail` message (the codebase convention).
    assert!(json["detail"].as_str().unwrap().contains("unknown pool"), "got {json}");
    // A rejected config must NOT be written to disk.
    assert!(!gateway_path.exists(), "invalid PUT must not persist gateway.toml");
}

#[tokio::test]
async fn gateway__write_requires_csrf() {
    let state = AppState::for_test().await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.put("/api/gateway").json(&serde_json::json!({})).await;
    assert_eq!(resp.status_code(), StatusCode::FORBIDDEN);
}

// ── virtual keys (M4 VK4c) ───────────────────────────────────────────────────

#[tokio::test]
async fn keys__crud_roundtrip_token_once_status_transitions() {
    let state = AppState::for_test().await;
    let (server, csrf) = with_csrf(state).await;

    // Empty to start.
    let resp = server.get("/api/keys").await;
    resp.assert_status_ok();
    assert!(resp.json::<serde_json::Value>()["rows"].as_array().unwrap().is_empty());

    // Create a key with a scope + budget; the POST response carries the token.
    let resp = server
        .post("/api/keys")
        .add_header("x-csrf-token", csrf.clone())
        .json(&serde_json::json!({
            "id": "ci-bot",
            "scope": { "provider": "anthropic" },
            "budget": { "period": "1d", "limit_cents": 5000, "action": "block" }
        }))
        .await;
    resp.assert_status_ok();
    let created = resp.json::<serde_json::Value>();
    assert_eq!(created["id"], "ci-bot");
    let token = created["token"].as_str().expect("POST returns the minted token");
    assert!(token.starts_with("swk_"), "token should be a swk_ secret, got {token}");

    // GET lists it as active and NEVER exposes the token.
    let resp = server.get("/api/keys").await;
    let json = resp.json::<serde_json::Value>();
    let rows = json["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["id"], "ci-bot");
    assert_eq!(row["status"], "active");
    assert_eq!(row["scope"]["provider"], "anthropic");
    assert_eq!(row["budget"]["limit_cents"], 5000);
    assert!(row.get("token").is_none(), "GET must never carry a token field");
    assert_no_secret(&json, &["token"], &[token]);

    // Revoke it.
    let resp = server.delete("/api/keys/ci-bot").add_header("x-csrf-token", csrf).await;
    resp.assert_status_ok();
    assert_eq!(resp.json::<serde_json::Value>()["revoked"], "ci-bot");

    // Status transitions to "revoked" (soft delete keeps the row).
    let resp = server.get("/api/keys").await;
    let json = resp.json::<serde_json::Value>();
    let rows = json["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "revoke is a soft delete; the row remains");
    assert_eq!(rows[0]["id"], "ci-bot");
    assert_eq!(rows[0]["status"], "revoked");
    assert!(rows[0]["revoked_at"].is_string(), "revoked row carries a revoked_at timestamp");
}

#[tokio::test]
async fn keys__write_requires_csrf() {
    let state = AppState::for_test().await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.post("/api/keys").json(&serde_json::json!({ "id": "x" })).await;
    assert_eq!(resp.status_code(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn keys__invalid_budget_returns_400() {
    let state = AppState::for_test().await;
    let (server, csrf) = with_csrf(state).await;

    // A bad budget period ⇒ the cap builder rejects it ⇒ 400 invalid_key,
    // and nothing is written.
    let resp = server
        .post("/api/keys")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({
            "id": "bad",
            "budget": { "period": "nope", "limit_cents": 100, "action": "block" }
        }))
        .await;
    assert_eq!(resp.status_code(), StatusCode::BAD_REQUEST);
    assert_eq!(resp.json::<serde_json::Value>()["error"], "invalid_key");

    // File unchanged: GET still empty.
    let resp = server.get("/api/keys").await;
    assert!(resp.json::<serde_json::Value>()["rows"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn keys__delete_unknown_returns_404() {
    let state = AppState::for_test().await;
    let (server, csrf) = with_csrf(state).await;
    let resp = server.delete("/api/keys/ghost").add_header("x-csrf-token", csrf).await;
    assert_eq!(resp.status_code(), StatusCode::NOT_FOUND);
    assert_eq!(resp.json::<serde_json::Value>()["error"], "not_found");
}

#[tokio::test]
async fn forecast_empty_snapshot_returns_no_rows() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/forecast").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert!(json["rows"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn forecast_seeded_cap_reports_row_with_usage() {
    use spendwall_policy::evaluate::SpendRequest;
    use spendwall_policy::types::{Cap, Period, PolicyState};
    use std::time::Duration;

    let state = AppState::for_test().await;

    // Seed one `alert` cap (action=Alert so spend is allowed AND accrues usage)
    // with a 30d window and a 10_000-cent limit.
    let cap = Cap {
        id: spendwall_core::CapId::parse("monthly").unwrap(),
        scope: spendwall_core::ScopePredicate::default(),
        period: Period(Duration::from_secs(30 * 86_400)),
        limit_cents: 10_000,
        action: spendwall_core::Action::Alert,
        alert_channels: vec![],
        reset: spendwall_policy::BudgetReset::Rolling,
        team_id: None,
    };
    state.policy.replace_state(PolicyState { caps: vec![cap], kill_switch_global: false }).await.unwrap();

    // Accrue 7_200 cents of usage against the window (allowed under an alert cap).
    state
        .policy
        .evaluate(SpendRequest {
            agent_id: spendwall_core::AgentId::parse("a1").unwrap(),
            provider: "openai".into(),
            model: "gpt-4".into(),
            tags: Default::default(),
            estimated_cost_cents: 7_200,
            app: None,
            key_id: None,
            team_id: None,
        })
        .await
        .unwrap();

    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/forecast").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    let rows = json["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["id"], "monthly");
    assert_eq!(row["period"], "30d");
    assert_eq!(row["limit_cents"], 10_000);
    assert_eq!(row["used_cents"], 7_200);
    // 7_200 over 30d ⇒ 240 cents/day; eta present; high burn ⇒ at_risk.
    assert_eq!(row["rate_cents_per_day"], 240);
    assert_eq!(row["status"], "at_risk");
    assert!(row["eta_to_breach_secs"].is_i64(), "at_risk row carries an integer eta");
}

/// Helper: build a router + TestServer and return the issued CSRF token.
async fn with_csrf(state: AppState) -> (axum_test::TestServer, String) {
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let token = server.get("/api/auth/check").await.json::<serde_json::Value>()["csrf_token"]
        .as_str()
        .unwrap()
        .to_string();
    (server, token)
}

// ── alerts / labels / test-alert (SP4 T2) ────────────────────────────────────

/// Recursively assert a JSON value contains no key named `key` and no string
/// value equal to `forbidden`. The security guard: a masked GET must NEVER
/// leak `smtp_pass`, the raw `slack_webhook`, or any secret string.
fn assert_no_secret(v: &serde_json::Value, forbidden_keys: &[&str], forbidden_vals: &[&str]) {
    match v {
        serde_json::Value::Object(map) => {
            for (k, val) in map {
                assert!(!forbidden_keys.contains(&k.as_str()), "leaked forbidden key `{k}` in {v}");
                assert_no_secret(val, forbidden_keys, forbidden_vals);
            }
        }
        serde_json::Value::Array(arr) => {
            for val in arr {
                assert_no_secret(val, forbidden_keys, forbidden_vals);
            }
        }
        serde_json::Value::String(s) => {
            assert!(!forbidden_vals.contains(&s.as_str()), "leaked secret value `{s}` in {v}");
        }
        _ => {}
    }
}

#[tokio::test]
async fn alerts__get_masks_secrets_and_defaults_empty() {
    let app = build_router(AppState::for_test().await);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.get("/api/config/alerts").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    // Default config has no slack webhook and no email.
    assert_eq!(json["has_slack_webhook"], false);
    assert_eq!(json["email"], serde_json::Value::Null);
    // Security regression guard: NEVER echo secrets back.
    assert_no_secret(&json, &["smtp_pass", "slack_webhook"], &[]);
}

#[tokio::test]
async fn alerts__put_slack_webhook_then_get_does_not_echo_it() {
    let state = AppState::for_test().await;
    let (server, csrf) = with_csrf(state).await;
    let secret = "https://hooks.slack.com/services/T000/B000/XXXXXXXX";
    let resp = server
        .put("/api/config/alerts")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({ "slack_webhook": secret }))
        .await;
    resp.assert_status_ok();
    assert_eq!(resp.json::<serde_json::Value>()["ok"], true);

    let resp = server.get("/api/config/alerts").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["has_slack_webhook"], true);
    // Presence flag only — the raw webhook string must NOT appear anywhere.
    assert_no_secret(&json, &["slack_webhook"], &[secret]);
}

#[tokio::test]
async fn alerts__put_without_csrf_returns_403() {
    let state = AppState::for_test().await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server
        .put("/api/config/alerts")
        .json(&serde_json::json!({ "slack_webhook": "https://hooks.slack.com/x" }))
        .await;
    assert_eq!(resp.status_code(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn alerts__omitted_smtp_pass_preserves_existing() {
    use spendwall_config::Config;
    let state = AppState::for_test().await;
    let config_path = state.config_path.clone();
    let (server, csrf) = with_csrf(state).await;

    // 1) Set an email config WITH a smtp_pass.
    let resp = server
        .put("/api/config/alerts")
        .add_header("x-csrf-token", csrf.clone())
        .json(&serde_json::json!({
            "email": {
                "from": "a@b.com",
                "to": ["ops@b.com"],
                "smtp_host": "smtp.b.com",
                "smtp_port": 587,
                "smtp_user": "user",
                "smtp_pass": "s3cret"
            }
        }))
        .await;
    resp.assert_status_ok();

    // 2) PUT again WITHOUT smtp_pass (omitted ⇒ keep existing). Change a
    // non-secret field so we can prove the write actually happened.
    let resp = server
        .put("/api/config/alerts")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({
            "email": {
                "from": "a@b.com",
                "to": ["ops@b.com", "more@b.com"],
                "smtp_host": "smtp.b.com",
                "smtp_port": 587,
                "smtp_user": "user"
            }
        }))
        .await;
    resp.assert_status_ok();

    // 3) Re-load config from disk: smtp_pass must be PRESERVED, recipients updated.
    let cfg = Config::load_from_path(&config_path).unwrap();
    let email = cfg.alerts.email.expect("email should be set");
    assert_eq!(email.smtp_pass.as_deref(), Some("s3cret"), "omitted smtp_pass must be preserved");
    assert_eq!(email.to, vec!["ops@b.com".to_string(), "more@b.com".to_string()]);
}

#[tokio::test]
async fn alerts__put_slack_only_preserves_email_block() {
    use spendwall_config::Config;
    let state = AppState::for_test().await;
    let config_path = state.config_path.clone();
    let (server, csrf) = with_csrf(state).await;

    // 1) Set an email block (with smtp_pass) AND a slack webhook.
    let resp = server
        .put("/api/config/alerts")
        .add_header("x-csrf-token", csrf.clone())
        .json(&serde_json::json!({
            "slack_webhook": "https://hooks.slack.com/services/T1/B1/first",
            "email": {
                "from": "a@b.com",
                "to": ["ops@b.com"],
                "smtp_host": "smtp.b.com",
                "smtp_port": 587,
                "smtp_user": "user",
                "smtp_pass": "p4ss"
            }
        }))
        .await;
    resp.assert_status_ok();

    // 2) PUT a body with ONLY a slack_webhook — NO `email` key at all. The
    // omitted email block must keep the existing channel (the bug this guards:
    // a slack-only PUT silently dropped the whole email block + password).
    let resp = server
        .put("/api/config/alerts")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({
            "slack_webhook": "https://hooks.slack.com/services/T2/B2/second"
        }))
        .await;
    resp.assert_status_ok();

    // 3) Re-load from disk (truth, not the masked GET): the email block must
    // STILL exist with every field — including smtp_pass — intact.
    let cfg = Config::load_from_path(&config_path).unwrap();
    let email = cfg.alerts.email.expect("email block must survive a slack-only PUT");
    assert_eq!(email.smtp_pass.as_deref(), Some("p4ss"), "omitted email block must keep smtp_pass");
    assert_eq!(email.from, "a@b.com");
    assert_eq!(email.to, vec!["ops@b.com".to_string()]);
    assert_eq!(email.smtp_host, "smtp.b.com");
    // And the slack webhook itself was updated by the second PUT.
    assert_eq!(cfg.alerts.slack_webhook.as_deref(), Some("https://hooks.slack.com/services/T2/B2/second"));
}

#[tokio::test]
async fn alerts__put_malformed_email_returns_400() {
    let state = AppState::for_test().await;
    let (server, csrf) = with_csrf(state).await;

    // Email block missing required fields (to/smtp_host/smtp_port) ⇒ the
    // in-handler deserialize fails ⇒ 400 with error "invalid_alerts".
    let resp = server
        .put("/api/config/alerts")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({ "email": { "from": "x@y.z" } }))
        .await;
    assert_eq!(resp.status_code(), StatusCode::BAD_REQUEST);
    assert_eq!(resp.json::<serde_json::Value>()["error"], "invalid_alerts");
}

#[tokio::test]
async fn labels__roundtrip_empty_then_set() {
    let state = AppState::for_test().await;
    let (server, csrf) = with_csrf(state).await;

    // Absent file ⇒ empty map.
    let resp = server.get("/api/labels").await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert!(json["rows"].as_object().unwrap().is_empty());

    // Set a couple of overrides.
    let resp = server
        .put("/api/labels")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({
            "node-mcp-server": "MCP server (custom)",
            "/Applications/MyAgent": "My Agent"
        }))
        .await;
    resp.assert_status_ok();

    // GET reflects it.
    let resp = server.get("/api/labels").await;
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["rows"]["node-mcp-server"], "MCP server (custom)");
    assert_eq!(json["rows"]["/Applications/MyAgent"], "My Agent");
}

#[tokio::test]
async fn labels__put_without_csrf_returns_403() {
    let state = AppState::for_test().await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.put("/api/labels").json(&serde_json::json!({ "x": "y" })).await;
    assert_eq!(resp.status_code(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn test_alert__no_channel_configured_returns_ok_false() {
    // Default config has no slack/email ⇒ 200 with ok:false, no network call.
    let state = AppState::for_test().await;
    let (server, csrf) = with_csrf(state).await;
    let resp = server.post("/api/alerts/test").add_header("x-csrf-token", csrf).await;
    resp.assert_status_ok();
    let json = resp.json::<serde_json::Value>();
    assert_eq!(json["ok"], false);
    assert!(json["detail"].as_str().unwrap().contains("no alert channel"));
}

#[tokio::test]
async fn test_alert__without_csrf_returns_403() {
    let state = AppState::for_test().await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server.post("/api/alerts/test").await;
    assert_eq!(resp.status_code(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn kill_switch__global_scope_calls_policy_engine() {
    let state = AppState::for_test().await;
    let policy = state.policy.clone();
    let (server, csrf) = with_csrf(state).await;

    let resp = server
        .post("/api/kill_switch")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({"scope": "global", "on": true, "reason": "emergency"}))
        .await;
    resp.assert_status_ok();
    assert_eq!(resp.json::<serde_json::Value>()["scope"], "global");
    assert_eq!(resp.json::<serde_json::Value>()["on"], true);

    // The global flag should be set on the policy actor; verify by calling
    // evaluate which should now return Blocked regardless of caps.
    let req = spendwall_policy::evaluate::SpendRequest {
        agent_id: spendwall_core::AgentId::parse("any").unwrap(),
        provider: "openai".into(),
        model: "gpt-4o".into(),
        tags: Default::default(),
        estimated_cost_cents: 1,
        app: None,
        key_id: None,
        team_id: None,
    };
    let d = policy.evaluate(req).await.unwrap();
    assert!(
        matches!(d, spendwall_core::PolicyDecision::Blocked { .. }),
        "expected Blocked after global kill-switch on, got {d:?}"
    );
}

#[tokio::test]
async fn kill_switch__agent_scope_on_cancels_token() {
    let state = AppState::for_test().await;
    let agent = spendwall_core::AgentId::parse("agent-x").unwrap();
    let token = state.kill_switch.token_for(&agent);
    assert!(!token.is_cancelled(), "token should start uncancelled");

    let (server, csrf) = with_csrf(state).await;
    let resp = server
        .post("/api/kill_switch")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({"scope": "agent:agent-x", "on": true, "reason": "test"}))
        .await;
    resp.assert_status_ok();
    assert_eq!(resp.json::<serde_json::Value>()["scope"], "agent:agent-x");
    assert_eq!(resp.json::<serde_json::Value>()["on"], true);

    // The token snapshot taken before the call should now be cancelled.
    assert!(token.is_cancelled(), "expected agent token cancelled after on=true");
}

#[tokio::test]
async fn kill_switch__agent_scope_off_releases_token() {
    let state = AppState::for_test().await;
    let agent = spendwall_core::AgentId::parse("agent-y").unwrap();
    // First cancel the token directly so we can verify release replaces it.
    let pre = state.kill_switch.token_for(&agent);
    state.kill_switch.cancel(&agent, "pre".into());
    assert!(pre.is_cancelled());

    let (server, csrf) = with_csrf(state.clone()).await;
    let resp = server
        .post("/api/kill_switch")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({"scope": "agent:agent-y", "on": false, "reason": "release"}))
        .await;
    resp.assert_status_ok();
    assert_eq!(resp.json::<serde_json::Value>()["on"], false);

    // After release, a freshly fetched token should NOT be cancelled.
    let post = state.kill_switch.token_for(&agent);
    assert!(!post.is_cancelled(), "expected fresh token uncancelled after on=false");
}

#[tokio::test]
async fn kill_switch__bad_scope_returns_400() {
    let state = AppState::for_test().await;
    let (server, csrf) = with_csrf(state).await;

    // Missing prefix.
    let resp = server
        .post("/api/kill_switch")
        .add_header("x-csrf-token", csrf.clone())
        .json(&serde_json::json!({"scope": "everything", "on": true, "reason": "x"}))
        .await;
    assert_eq!(resp.status_code(), StatusCode::BAD_REQUEST);
    assert_eq!(resp.json::<serde_json::Value>()["error"], "invalid_scope");

    // Malformed agent id (illegal char).
    let resp = server
        .post("/api/kill_switch")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({"scope": "agent:bad id!", "on": true, "reason": "x"}))
        .await;
    assert_eq!(resp.status_code(), StatusCode::BAD_REQUEST);
    assert_eq!(resp.json::<serde_json::Value>()["error"], "invalid_agent_id");
}

#[tokio::test]
async fn kill_switch__missing_csrf_returns_403() {
    let state = AppState::for_test().await;
    let app = build_router(state);
    let server = axum_test::TestServer::new(app).unwrap();
    let resp = server
        .post("/api/kill_switch")
        .json(&serde_json::json!({"scope": "global", "on": true, "reason": "x"}))
        .await;
    assert_eq!(resp.status_code(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn kill_switch__emits_changed_event_on_both_scopes() {
    let state = AppState::for_test().await;
    // Subscribe BEFORE issuing requests so we don't miss any broadcasts.
    let mut rx = state.events.subscribe();
    let (server, csrf) = with_csrf(state).await;

    // Global scope event.
    server
        .post("/api/kill_switch")
        .add_header("x-csrf-token", csrf.clone())
        .json(&serde_json::json!({"scope": "global", "on": true, "reason": "g"}))
        .await
        .assert_status_ok();
    let ev = rx.recv().await.expect("global event");
    match ev {
        PanelEvent::KillSwitchChanged { on, ref reason } => {
            assert!(on);
            assert!(reason.contains('g'));
        }
        other => panic!("expected KillSwitchChanged, got {other:?}"),
    }

    // Agent scope event.
    server
        .post("/api/kill_switch")
        .add_header("x-csrf-token", csrf)
        .json(&serde_json::json!({"scope": "agent:zeta", "on": true, "reason": "a"}))
        .await
        .assert_status_ok();
    let ev = rx.recv().await.expect("agent event");
    match ev {
        PanelEvent::KillSwitchChanged { on, ref reason } => {
            assert!(on);
            assert!(
                reason.contains("agent:zeta"),
                "agent-scope event reason should encode scope, got: {reason:?}"
            );
        }
        other => panic!("expected KillSwitchChanged, got {other:?}"),
    }
}
