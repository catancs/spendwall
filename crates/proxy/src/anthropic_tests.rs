#![allow(non_snake_case)]
use super::server::{build_router, ProxyState};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use spendwall_audit::AuditWriter;
use spendwall_config::schema::{ModelPrice, PricingTable};
use spendwall_config::PricingHandle;
use spendwall_core::{Action, CapId, ScopePredicate};
use spendwall_panel::PanelEventSender;
use spendwall_policy::types::{Cap, Period};
use spendwall_policy::{kill_switch::KillSwitchMap, types::PolicyState, PolicyEngine};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// --- M6 gateway integration tests ------------------------------------------
use spendwall_gateway::{CacheCfg, GatewayConfig, GatewayState, Match, Member, Pool, RequestDesc, Rule};

/// Build a `ProxyState` with a caller-supplied gateway config and optional
/// blocking cap, backed by a real SQLite pool. Returns the state, the pool,
/// and the shared `GatewayState` (so a test can seed the cache directly).
async fn state_with_gateway(
    gateway_cfg: GatewayConfig,
    caps: Vec<Cap>,
) -> (ProxyState, sqlx::SqlitePool, Arc<GatewayState>) {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let tx = handle.sender();
    std::mem::forget(dir);
    let pricing = PricingTable {
        models: vec![ModelPrice {
            provider: "anthropic".into(),
            name: "claude-3-5-sonnet-*".into(),
            input_cents_per_1m: 300,
            output_cents_per_1m: 1500,
        }],
    };
    let gateway = Arc::new(GatewayState::from_config(gateway_cfg));
    let state = ProxyState {
        policy: PolicyEngine::spawn(PolicyState { caps, kill_switch_global: false }),
        audit_tx: Arc::new(tx),
        kill_switch: KillSwitchMap::new(),
        pricing: PricingHandle::new(pricing),
        // Dead single-upstream defaults: a gateway-routed request must NEVER
        // touch these. If a test wrongly falls through to Route::Default it
        // hits 127.0.0.1:1 and fails loudly.
        upstream_openai: "http://127.0.0.1:1".into(),
        upstream_anthropic: "http://127.0.0.1:1".into(),
        events: PanelEventSender::new(),
        pool: pool.clone(),
        team_resolver: spendwall_audit::AgentTeamResolver::new(pool.clone()),
        approval_ttl: std::time::Duration::from_secs(300),
        tokenizer: spendwall_config::TokenizerHandle::default(),
        anthropic_count_cfg: crate::anthropic_count::CountConfig {
            client: reqwest::Client::new(),
            usage_base: "http://127.0.0.1:1".into(),
            timeout: std::time::Duration::from_millis(10),
            api_key: "sk-fake".into(),
        },
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            Vec::new(),
            pool.clone(),
            spendwall_alerts::DispatcherConfig::default(),
        )),
        anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
            spendwall_anomaly::AnomalyCfg::from_parts(
                false,
                0.3,
                3.0,
                20,
                std::time::Duration::from_secs(3600),
            ),
        )),
        fail_open_on_policy_unavailable: true,
        gateway: gateway.clone(),
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
    };
    (state, pool, gateway)
}

/// A pool of one member at `base_url`. `cache` toggles the response cache.
fn one_member_pool(name: &str, base_url: &str, cache: bool) -> Pool {
    Pool {
        name: name.into(),
        wire: "anthropic".into(),
        cache,
        members: vec![Member { base_url: base_url.into(), weight: 1, headers: HashMap::new() }],
        health: Default::default(),
    }
}

fn rule_claude(pool: &str) -> Rule {
    Rule {
        matcher: Match { model: Some("claude-*".into()), agent: None, tag: HashMap::new() },
        pool: pool.into(),
    }
}

const ANTHROPIC_BODY: &str =
    r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;

fn anthropic_request(agent: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", agent)
        .body(Body::from(ANTHROPIC_BODY))
        .unwrap()
}

/// A blocking cap that trips on any non-zero estimate (limit_cents = 1).
fn blocking_cap() -> Cap {
    Cap {
        id: CapId::parse("tiny-cap").unwrap(),
        scope: ScopePredicate::default(),
        period: Period(std::time::Duration::from_secs(3600)),
        limit_cents: 1,
        action: Action::Block,
        alert_channels: vec![],
        reset: spendwall_policy::BudgetReset::Rolling,
        team_id: None,
    }
}

#[tokio::test]
async fn gateway_cache_hit_serves_without_upstream_and_bypasses_policy() {
    // A cache-enabled pool whose member points at a dead address (so a real
    // forward would fail) + a BLOCKING cap (so policy would 402). We seed the
    // cache directly, then issue the matching request: a CacheHit must return
    // the cached body (200), never touch the upstream, and skip policy.
    let cfg = GatewayConfig {
        pools: vec![one_member_pool("p", "http://127.0.0.1:1", true)],
        rules: vec![rule_claude("p")],
        cache: CacheCfg::default(),
    };
    let (state, _pool, gateway) = state_with_gateway(cfg, vec![blocking_cap()]).await;

    // Seed the cache under the exact key this request will produce.
    let tags = HashMap::new();
    let desc = RequestDesc {
        wire: "anthropic",
        model: "claude-3-5-sonnet-20241022",
        agent: Some("agent-cache"),
        tags: &tags,
        path: "/v1/messages",
        streaming: false,
    };
    let cached = spendwall_gateway::CachedResponse {
        status: 200,
        headers: vec![("content-type".into(), "application/json".into())],
        body: br#"{"id":"cached_msg","from":"cache"}"#.to_vec(),
    };
    gateway.maybe_store(&desc, ANTHROPIC_BODY.as_bytes(), &cached).await;

    let app = build_router(state);
    let resp = app.oneshot(anthropic_request("agent-cache")).await.unwrap();
    // 200 (cache), NOT 402 (blocking cap) and NOT 502 (dead upstream).
    assert_eq!(resp.status(), StatusCode::OK, "cache hit must bypass the blocking cap and the upstream");
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["id"], "cached_msg");
    assert_eq!(v["from"], "cache");
}

#[tokio::test]
async fn gateway_engaged_kill_switch_blocks_even_a_cache_hit() {
    // Same seeded-cache setup, but the agent's kill switch is engaged BEFORE
    // the request. The kill-switch guard precedes the cache, so even a present
    // cache entry must NOT be served — expect 499.
    let cfg = GatewayConfig {
        pools: vec![one_member_pool("p", "http://127.0.0.1:1", true)],
        rules: vec![rule_claude("p")],
        cache: CacheCfg::default(),
    };
    let (state, _pool, gateway) = state_with_gateway(cfg, vec![]).await;

    let tags = HashMap::new();
    let desc = RequestDesc {
        wire: "anthropic",
        model: "claude-3-5-sonnet-20241022",
        agent: Some("agent-killed-cache"),
        tags: &tags,
        path: "/v1/messages",
        streaming: false,
    };
    let cached = spendwall_gateway::CachedResponse {
        status: 200,
        headers: vec![],
        body: b"should-never-be-served".to_vec(),
    };
    gateway.maybe_store(&desc, ANTHROPIC_BODY.as_bytes(), &cached).await;

    // Engage the kill switch for this agent up front.
    let agent_id = spendwall_core::AgentId::parse("agent-killed-cache").unwrap();
    let _t = state.kill_switch.token_for(&agent_id);
    state.kill_switch.cancel(&agent_id, "test-pre-engaged".into());

    let app = build_router(state);
    let resp = app.oneshot(anthropic_request("agent-killed-cache")).await.unwrap();
    assert_eq!(resp.status(), 499, "engaged kill switch must block even a cache hit");
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    assert_ne!(&bytes[..], b"should-never-be-served", "cache body must not leak");
}

#[tokio::test]
async fn gateway_failover_advances_past_5xx_to_a_healthy_member() {
    // Pool with two members: the first returns 503 (retryable) and the second
    // returns 200. The failover loop must advance and serve the second.
    let bad = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(503).set_body_string("upstream overloaded"))
        .mount(&bad)
        .await;
    let good = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id":"msg_from_second",
            "usage":{"input_tokens":1,"output_tokens":1}
        })))
        .mount(&good)
        .await;

    // weight: first member higher so SWRR picks it first, then fails over.
    let pool = Pool {
        name: "p".into(),
        wire: "anthropic".into(),
        cache: false,
        members: vec![
            Member { base_url: bad.uri(), weight: 5, headers: HashMap::new() },
            Member { base_url: good.uri(), weight: 1, headers: HashMap::new() },
        ],
        health: Default::default(),
    };
    let cfg = GatewayConfig { pools: vec![pool], rules: vec![rule_claude("p")], cache: CacheCfg::default() };
    let (state, _pool, _gw) = state_with_gateway(cfg, vec![]).await;

    let app = build_router(state);
    let resp = app.oneshot(anthropic_request("agent-failover")).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "should fail over from 503 to the healthy member");
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["id"], "msg_from_second");
}

#[tokio::test]
async fn gateway_non_retryable_4xx_returns_immediately_without_failover() {
    // First member returns 400 (non-retryable). The loop must NOT advance to
    // the second member — the 400 is the caller's error, returned as-is. The
    // second member is a "tripwire" that returns 200; if we wrongly fail over
    // the body would be the second member's, so we assert it is NOT.
    let first = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": {"type": "invalid_request", "message": "bad"}
        })))
        .mount(&first)
        .await;
    let tripwire = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id":"tripwire_should_not_be_hit",
            "usage":{"input_tokens":1,"output_tokens":1}
        })))
        .mount(&tripwire)
        .await;

    let pool = Pool {
        name: "p".into(),
        wire: "anthropic".into(),
        cache: false,
        members: vec![
            Member { base_url: first.uri(), weight: 5, headers: HashMap::new() },
            Member { base_url: tripwire.uri(), weight: 1, headers: HashMap::new() },
        ],
        health: Default::default(),
    };
    let cfg = GatewayConfig { pools: vec![pool], rules: vec![rule_claude("p")], cache: CacheCfg::default() };
    let (state, _pool, _gw) = state_with_gateway(cfg, vec![]).await;

    let app = build_router(state);
    let resp = app.oneshot(anthropic_request("agent-4xx")).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "non-retryable 4xx must be returned as-is");
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["error"]["type"], "invalid_request");
    assert_ne!(v["id"], "tripwire_should_not_be_hit", "must NOT have failed over on a 4xx");
}

#[tokio::test]
async fn gateway_all_targets_exhausted_returns_503() {
    // Both members return 503 (retryable). The loop exhausts them and the
    // proxy returns 503 with the content-free all_upstreams_unavailable body.
    let a = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&a)
        .await;
    let b = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&b)
        .await;
    let pool = Pool {
        name: "p".into(),
        wire: "anthropic".into(),
        cache: false,
        members: vec![
            Member { base_url: a.uri(), weight: 1, headers: HashMap::new() },
            Member { base_url: b.uri(), weight: 1, headers: HashMap::new() },
        ],
        health: Default::default(),
    };
    let cfg = GatewayConfig { pools: vec![pool], rules: vec![rule_claude("p")], cache: CacheCfg::default() };
    let (state, pool, _gw) = state_with_gateway(cfg, vec![]).await;

    let app = build_router(state);
    let resp = app.oneshot(anthropic_request("agent-exhausted")).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["error"]["type"], "all_upstreams_unavailable");
    // And an unreachable audit row is emitted.
    let row = wait_for_outcome(&pool, "upstream_unreachable", std::time::Duration::from_millis(500))
        .await
        .expect("503 exhaustion should emit an upstream_unreachable audit row");
    assert_eq!(row.0, "upstream_unreachable");
}

#[tokio::test]
async fn gateway_inert_default_config_uses_legacy_single_upstream_path() {
    // With an empty (default) gateway config no rule matches → Route::Default
    // → the legacy single-upstream forward to `upstream_anthropic`. Behavior
    // must be identical to today: 200 with the upstream body.
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id":"legacy_default",
            "usage":{"input_tokens":1,"output_tokens":1}
        })))
        .mount(&upstream)
        .await;
    // Inert gateway; route to the real upstream via upstream_anthropic.
    let (mut state, _pool, _gw) = state_with_gateway(GatewayConfig::default(), vec![]).await;
    state.upstream_anthropic = upstream.uri();

    let app = build_router(state);
    let resp = app.oneshot(anthropic_request("agent-default")).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["id"], "legacy_default");
}

/// Build a `ProxyState` backed by a real SQLite pool, returning both.
/// The tempdir is leaked intentionally (same pattern as existing helpers).
async fn proxy_state_with_pool(upstream: String) -> (ProxyState, sqlx::SqlitePool) {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let tx = handle.sender();
    std::mem::forget(dir);
    let pricing = PricingTable {
        models: vec![ModelPrice {
            provider: "anthropic".into(),
            name: "claude-3-5-sonnet-*".into(),
            input_cents_per_1m: 300,
            output_cents_per_1m: 1500,
        }],
    };
    let state = ProxyState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(tx),
        kill_switch: KillSwitchMap::new(),
        pricing: PricingHandle::new(pricing),
        upstream_openai: "http://127.0.0.1:1".into(),
        upstream_anthropic: upstream,
        events: PanelEventSender::new(),
        pool: pool.clone(),
        approval_ttl: std::time::Duration::from_secs(300),
        tokenizer: spendwall_config::TokenizerHandle::default(),
        anthropic_count_cfg: crate::anthropic_count::CountConfig {
            client: reqwest::Client::new(),
            usage_base: "http://127.0.0.1:1".into(), // dead — falls back to bytes/4
            timeout: std::time::Duration::from_millis(10),
            api_key: "sk-fake".into(),
        },
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            Vec::new(),
            pool.clone(),
            spendwall_alerts::DispatcherConfig::default(),
        )),
        anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
            spendwall_anomaly::AnomalyCfg::from_parts(
                false,
                0.3,
                3.0,
                20,
                std::time::Duration::from_secs(3600),
            ),
        )),
        fail_open_on_policy_unavailable: true,
        gateway: std::sync::Arc::new(spendwall_gateway::GatewayState::from_config(
            spendwall_gateway::GatewayConfig::default(),
        )),
        team_resolver: spendwall_audit::AgentTeamResolver::new(pool.clone()),
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
    };
    (state, pool)
}

#[tokio::test]
async fn proxy_fails_closed_returns_503_when_policy_engine_dead() {
    // Pinned: when fail_open=false and the policy engine is unreachable,
    // the proxy refuses to forward to upstream. 503 (not 402) because the
    // request was never *evaluated* — clients should treat this as a
    // transient unavailability, not a hard cap-block.
    let (mut state, _pool) = proxy_state_with_pool("http://127.0.0.1:1".into()).await;
    state.policy = PolicyEngine::dead();
    state.fail_open_on_policy_unavailable = false;
    let app = build_router(state);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("Spendwall-Agent", "a1")
        .body(Body::from(
            r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["error"]["type"], "policy_unavailable");
}

#[tokio::test]
async fn proxy_fails_open_passes_request_when_policy_engine_dead() {
    // Default behavior: dead engine + fail_open=true → request gets the
    // synthetic Allowed decision and proceeds to upstream. The upstream
    // mock returns 200 so we can confirm the request was forwarded.
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .mount(&upstream)
        .await;
    let (mut state, _pool) = proxy_state_with_pool(upstream.uri()).await;
    state.policy = PolicyEngine::dead();
    state.fail_open_on_policy_unavailable = true; // explicit, matches default
    let app = build_router(state);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("Spendwall-Agent", "a1")
        .body(Body::from(
            r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    // Upstream returned 200 → proxy propagated it. The exact body is
    // less interesting than confirming the proxy did NOT short-circuit
    // with 503; that's the regression we're guarding against.
    assert_eq!(resp.status(), StatusCode::OK);
}

/// Poll the pool for a spend_events row matching `outcome`, up to `deadline`.
/// Mirrors `wait_for_audit_outcome` in `crates/integration/tests/proxy_e2e.rs`;
/// kept inline because the two helpers live in different test crates.
async fn wait_for_outcome(
    pool: &sqlx::SqlitePool,
    outcome: &str,
    deadline: std::time::Duration,
) -> Option<(String, String, String)> {
    let start = std::time::Instant::now();
    loop {
        let row: Option<(String, String, String)> = sqlx::query_as(
            "SELECT outcome, decision, binding_caps FROM spend_events WHERE outcome = ? LIMIT 1",
        )
        .bind(outcome)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        if row.is_some() {
            return row;
        }
        if start.elapsed() >= deadline {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

async fn proxy_state_with_upstream(upstream: String) -> ProxyState {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let tx = handle.sender();
    std::mem::forget(dir);
    let pricing = PricingTable {
        models: vec![ModelPrice {
            provider: "anthropic".into(),
            name: "claude-3-5-sonnet-*".into(),
            input_cents_per_1m: 300,
            output_cents_per_1m: 1500,
        }],
    };
    ProxyState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(tx),
        kill_switch: KillSwitchMap::new(),
        pricing: PricingHandle::new(pricing),
        upstream_openai: "http://127.0.0.1:1".into(),
        upstream_anthropic: upstream,
        events: PanelEventSender::new(),
        pool: pool.clone(),
        approval_ttl: std::time::Duration::from_secs(300),
        tokenizer: spendwall_config::TokenizerHandle::default(),
        anthropic_count_cfg: crate::anthropic_count::CountConfig {
            client: reqwest::Client::new(),
            usage_base: "http://127.0.0.1:1".into(), // dead — falls back to bytes/4
            timeout: std::time::Duration::from_millis(10),
            api_key: "sk-fake".into(),
        },
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            Vec::new(),
            pool.clone(),
            spendwall_alerts::DispatcherConfig::default(),
        )),
        anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
            spendwall_anomaly::AnomalyCfg::from_parts(
                false,
                0.3,
                3.0,
                20,
                std::time::Duration::from_secs(3600),
            ),
        )),
        fail_open_on_policy_unavailable: true,
        gateway: std::sync::Arc::new(spendwall_gateway::GatewayState::from_config(
            spendwall_gateway::GatewayConfig::default(),
        )),
        team_resolver: spendwall_audit::AgentTeamResolver::new(pool.clone()),
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
    }
}

#[tokio::test]
async fn anthropic_messages_happy_path_forwards_to_upstream_and_returns_body() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "msg_01",
            "type": "message",
            "model": "claude-3-5-sonnet-20241022",
            "content": [{"type":"text","text":"hi back"}],
            "usage": {"input_tokens": 12, "output_tokens": 5}
        })))
        .mount(&upstream)
        .await;

    let app = build_router(proxy_state_with_upstream(upstream.uri()).await);
    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("x-api-key", "sk-anthropic-stub")
        .header("spendwall-agent", "agent-001")
        .header("spendwall-tag-customer_id", "acme")
        .body(Body::from(body))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["id"], "msg_01");
}

#[tokio::test]
async fn anthropic_messages_returns_400_on_missing_model_field() {
    let upstream = MockServer::start().await;
    let app = build_router(proxy_state_with_upstream(upstream.uri()).await);
    let body = r#"{"messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn anthropic_returns_402_when_cap_already_exhausted() {
    let upstream = MockServer::start().await;
    // No upstream mock — if the proxy tries to forward, the test catches it
    // because wiremock returns 404 by default.
    let upstream_url = upstream.uri();

    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let tx = handle.sender();
    std::mem::forget(dir);
    let pricing = PricingTable {
        models: vec![ModelPrice {
            provider: "anthropic".into(),
            name: "claude-3-5-sonnet-*".into(),
            input_cents_per_1m: 300,
            output_cents_per_1m: 1500,
        }],
    };

    // Cap with limit_cents = 1, so any non-zero estimate exceeds it.
    let cap = Cap {
        id: CapId::parse("tiny-cap").unwrap(),
        scope: ScopePredicate::default(),
        period: Period(std::time::Duration::from_secs(3600)),
        limit_cents: 1,
        action: Action::Block,
        alert_channels: vec![],
        reset: spendwall_policy::BudgetReset::Rolling,
        team_id: None,
    };
    let state = PolicyState { caps: vec![cap], kill_switch_global: false };
    let policy = PolicyEngine::spawn(state);

    let proxy_state = ProxyState {
        policy,
        audit_tx: Arc::new(tx),
        kill_switch: KillSwitchMap::new(),
        pricing: PricingHandle::new(pricing),
        upstream_openai: "http://127.0.0.1:1".into(),
        upstream_anthropic: upstream_url,
        events: PanelEventSender::new(),
        pool: pool.clone(),
        approval_ttl: std::time::Duration::from_secs(300),
        tokenizer: spendwall_config::TokenizerHandle::default(),
        anthropic_count_cfg: crate::anthropic_count::CountConfig {
            client: reqwest::Client::new(),
            usage_base: "http://127.0.0.1:1".into(), // dead — falls back to bytes/4
            timeout: std::time::Duration::from_millis(10),
            api_key: "sk-fake".into(),
        },
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            Vec::new(),
            pool.clone(),
            spendwall_alerts::DispatcherConfig::default(),
        )),
        anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
            spendwall_anomaly::AnomalyCfg::from_parts(
                false,
                0.3,
                3.0,
                20,
                std::time::Duration::from_secs(3600),
            ),
        )),
        fail_open_on_policy_unavailable: true,
        gateway: std::sync::Arc::new(spendwall_gateway::GatewayState::from_config(
            spendwall_gateway::GatewayConfig::default(),
        )),
        team_resolver: spendwall_audit::AgentTeamResolver::new(pool.clone()),
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
    };
    let app = build_router(proxy_state);

    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-1")
        .body(Body::from(body))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 402);
    let v: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["error"]["type"], "spendwall_blocked");
    assert_eq!(v["error"]["cap_id"], "tiny-cap");
}

#[tokio::test]
async fn proxy_aborts_when_per_agent_kill_switch_fires_during_upstream_call() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(2)).set_body_json(
            serde_json::json!({
                "id":"msg_x",
                "usage":{"input_tokens":1,"output_tokens":1}
            }),
        ))
        .mount(&upstream)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let tx = handle.sender();
    std::mem::forget(dir);

    let kill_switch = KillSwitchMap::new();
    let agent_id = spendwall_core::AgentId::parse("agent-killed").unwrap();
    let _t = kill_switch.token_for(&agent_id); // ensure entry exists

    let state = ProxyState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(tx),
        kill_switch: kill_switch.clone(),
        pricing: PricingHandle::new(PricingTable::default()),
        upstream_openai: "http://127.0.0.1:1".into(),
        upstream_anthropic: upstream.uri(),
        events: PanelEventSender::new(),
        pool: pool.clone(),
        approval_ttl: std::time::Duration::from_secs(300),
        tokenizer: spendwall_config::TokenizerHandle::default(),
        anthropic_count_cfg: crate::anthropic_count::CountConfig {
            client: reqwest::Client::new(),
            usage_base: "http://127.0.0.1:1".into(), // dead — falls back to bytes/4
            timeout: std::time::Duration::from_millis(10),
            api_key: "sk-fake".into(),
        },
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            Vec::new(),
            pool.clone(),
            spendwall_alerts::DispatcherConfig::default(),
        )),
        anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
            spendwall_anomaly::AnomalyCfg::from_parts(
                false,
                0.3,
                3.0,
                20,
                std::time::Duration::from_secs(3600),
            ),
        )),
        fail_open_on_policy_unavailable: true,
        gateway: std::sync::Arc::new(spendwall_gateway::GatewayState::from_config(
            spendwall_gateway::GatewayConfig::default(),
        )),
        team_resolver: spendwall_audit::AgentTeamResolver::new(pool.clone()),
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
    };
    let app = build_router(state);

    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-killed")
        .body(Body::from(body))
        .unwrap();

    // Cancel the agent shortly after the request begins.
    let killer = kill_switch.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        killer.cancel(&agent_id, "test".into());
    });

    let started = std::time::Instant::now();
    let resp = app.oneshot(req).await.unwrap();
    let elapsed = started.elapsed();
    assert_eq!(resp.status(), 499); // client_cancelled, by convention
    assert!(elapsed < std::time::Duration::from_millis(500), "expected fast cancel, took {elapsed:?}");
}

#[tokio::test]
async fn proxy_decision_fallback_is_allowed_when_evaluate_errs() {
    // We don't have a way to kill the policy actor in the test, but we can
    // verify the decision-string mapping is what we expect for the fail-open
    // branch (Allowed with empty alerts).
    let d = spendwall_core::PolicyDecision::default();
    let s = crate::anthropic::__test_decision_str(&d);
    assert_eq!(s, "allowed");
    // Suppress unused import warning.
    let _ = std::any::type_name::<spendwall_policy::types::PolicyError>();
}

// --- Approval-hold tests (Phase 4 Task 26) ---------------------------------
//
// Build a `ProxyState` whose only cap forces `ApprovalRequired` for any
// non-zero estimate. The shared `pool` is exposed so a parallel task can
// flip the pending row.

async fn approval_required_state_with_ttl(
    upstream: String,
    ttl: std::time::Duration,
) -> (ProxyState, sqlx::SqlitePool) {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let tx = handle.sender();
    std::mem::forget(dir);
    let pricing = PricingTable {
        models: vec![ModelPrice {
            provider: "anthropic".into(),
            name: "claude-3-5-sonnet-*".into(),
            input_cents_per_1m: 300,
            output_cents_per_1m: 1500,
        }],
    };
    let cap = Cap {
        id: CapId::parse("approve-cap").unwrap(),
        scope: ScopePredicate::default(),
        period: Period(std::time::Duration::from_secs(3600)),
        limit_cents: 1, // tiny limit → any non-zero estimate triggers RequireApproval
        action: Action::RequireApproval,
        alert_channels: vec![],
        reset: spendwall_policy::BudgetReset::Rolling,
        team_id: None,
    };
    let policy = PolicyEngine::spawn(PolicyState { caps: vec![cap], kill_switch_global: false });
    let state = ProxyState {
        policy,
        audit_tx: Arc::new(tx),
        kill_switch: KillSwitchMap::new(),
        pricing: PricingHandle::new(pricing),
        upstream_openai: "http://127.0.0.1:1".into(),
        upstream_anthropic: upstream,
        events: PanelEventSender::new(),
        pool: pool.clone(),
        approval_ttl: ttl,
        tokenizer: spendwall_config::TokenizerHandle::default(),
        anthropic_count_cfg: crate::anthropic_count::CountConfig {
            client: reqwest::Client::new(),
            usage_base: "http://127.0.0.1:1".into(), // dead — falls back to bytes/4
            timeout: std::time::Duration::from_millis(10),
            api_key: "sk-fake".into(),
        },
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            Vec::new(),
            pool.clone(),
            spendwall_alerts::DispatcherConfig::default(),
        )),
        anomaly: std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
            spendwall_anomaly::AnomalyCfg::from_parts(
                false,
                0.3,
                3.0,
                20,
                std::time::Duration::from_secs(3600),
            ),
        )),
        fail_open_on_policy_unavailable: true,
        gateway: std::sync::Arc::new(spendwall_gateway::GatewayState::from_config(
            spendwall_gateway::GatewayConfig::default(),
        )),
        team_resolver: spendwall_audit::AgentTeamResolver::new(pool.clone()),
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(Vec::new())),
    };
    (state, pool)
}

async fn first_pending_id(pool: &sqlx::SqlitePool) -> Option<String> {
    spendwall_audit::approvals::list_pending(pool)
        .await
        .ok()
        .and_then(|rows| rows.first().map(|r| r.id.clone()))
}

#[tokio::test]
async fn approval_required_grants_within_ttl_then_forwards() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id":"msg_app",
            "usage":{"input_tokens":1,"output_tokens":1}
        })))
        .mount(&upstream)
        .await;

    let (state, pool) =
        approval_required_state_with_ttl(upstream.uri(), std::time::Duration::from_secs(5)).await;
    let app = build_router(state);
    let pool_for_grant = pool.clone();

    // Parallel task: grant the first pending approval as soon as it appears.
    tokio::spawn(async move {
        for _ in 0..200 {
            if let Some(id) = first_pending_id(&pool_for_grant).await {
                spendwall_audit::approvals::mark_resolved(
                    &pool_for_grant,
                    &id,
                    spendwall_audit::approvals::ResolveAction::Granted,
                    None,
                )
                .await
                .unwrap();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("no pending approval appeared within 4s");
    });

    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-app")
        .body(Body::from(body))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["id"], "msg_app");
}

#[tokio::test]
async fn approval_required_denied_returns_402() {
    let upstream = MockServer::start().await;
    // No mount: if the proxy wrongly forwards on Denied, wiremock returns 404
    // and our 402 assertion would fail.
    let (state, pool) =
        approval_required_state_with_ttl(upstream.uri(), std::time::Duration::from_secs(5)).await;
    let app = build_router(state);
    let pool_for_deny = pool.clone();

    tokio::spawn(async move {
        for _ in 0..200 {
            if let Some(id) = first_pending_id(&pool_for_deny).await {
                spendwall_audit::approvals::mark_resolved(
                    &pool_for_deny,
                    &id,
                    spendwall_audit::approvals::ResolveAction::Denied,
                    None,
                )
                .await
                .unwrap();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("no pending approval appeared within 4s");
    });

    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-deny")
        .body(Body::from(body))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::PAYMENT_REQUIRED);
    let v: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["error"]["type"], "spendwall_blocked");
}

#[tokio::test]
async fn approval_required_times_out_returns_504() {
    let upstream = MockServer::start().await;
    // No grant/deny task — TTL elapses, proxy must return 504.
    let (state, _pool) =
        approval_required_state_with_ttl(upstream.uri(), std::time::Duration::from_millis(300)).await;
    let app = build_router(state);

    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-tmo")
        .body(Body::from(body))
        .unwrap();
    let started = std::time::Instant::now();
    let resp = app.oneshot(req).await.unwrap();
    let elapsed = started.elapsed();
    assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
    assert!(
        elapsed >= std::time::Duration::from_millis(200),
        "expected to wait ~TTL before timing out, took {elapsed:?}"
    );
    assert!(elapsed < std::time::Duration::from_secs(2), "timeout took longer than expected: {elapsed:?}");
    let v: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["error"]["type"], "approval_timeout");
}

// --- Plan-3 Phase 1: audit-drop gap tests ----------------------------------

#[tokio::test]
async fn anthropic__blocked_decision_emits_cap_blocked_audit_row() {
    let upstream = MockServer::start().await;
    let upstream_url = upstream.uri();

    let cap = Cap {
        id: CapId::parse("test-cap").unwrap(),
        action: Action::Block,
        scope: ScopePredicate::default(),
        period: Period(std::time::Duration::from_secs(3600)),
        limit_cents: 1,
        alert_channels: vec![],
        reset: spendwall_policy::BudgetReset::Rolling,
        team_id: None,
    };
    let state_val = PolicyState { caps: vec![cap], kill_switch_global: false };

    let (mut proxy_state, pool) = proxy_state_with_pool(upstream_url).await;
    proxy_state.policy = PolicyEngine::spawn(state_val);
    let app = build_router(proxy_state);

    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}],"max_tokens":10}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-blocked-audit")
        .body(Body::from(body))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 402);

    let row = wait_for_outcome(&pool, "cap_blocked", std::time::Duration::from_millis(300))
        .await
        .expect("cap_blocked audit row should be written after blocked decision");
    let (outcome, decision, binding_caps) = row;
    assert_eq!(outcome, "cap_blocked");
    assert_eq!(decision, "blocked");
    // binding_caps is stored as JSON array: ["test-cap"]
    let caps: Vec<String> = serde_json::from_str(&binding_caps).unwrap();
    assert_eq!(caps, vec!["test-cap"]);
}

// --- Plan-3 Phase 3: streaming passthrough + post-stream audit ----------

#[tokio::test]
async fn anthropic__streaming_response_passes_through_bytes_and_audits_usage() {
    use sha2::{Digest, Sha256};

    let sse_body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-3-5-sonnet-20241022\",\"usage\":{\"input_tokens\":13,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":13,\"output_tokens\":42}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );

    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(sse_body.as_bytes().to_vec(), "text/event-stream"),
        )
        .mount(&upstream)
        .await;

    let (proxy_state, pool) = proxy_state_with_pool(upstream.uri()).await;
    let app = build_router(proxy_state);

    let body = serde_json::json!({
        "model": "claude-3-5-sonnet-20241022",
        "stream": true,
        "max_tokens": 100,
        "messages": [{"role":"user","content":"hi"}]
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-stream-1")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get("content-type").unwrap().to_str().unwrap(), "text/event-stream");

    let collected = resp.into_body().collect().await.unwrap().to_bytes();
    let mut h = Sha256::new();
    h.update(sse_body.as_bytes());
    let upstream_sha = format!("{:x}", h.finalize());
    let mut h2 = Sha256::new();
    h2.update(&collected);
    let proxy_sha = format!("{:x}", h2.finalize());
    assert_eq!(upstream_sha, proxy_sha, "byte-for-byte fidelity");

    // Wait for the post-stream audit row, query input/output tokens directly.
    let started = std::time::Instant::now();
    let row = loop {
        let row: Option<(String, Option<i64>, Option<i64>)> = sqlx::query_as(
            "SELECT outcome, input_tokens, output_tokens FROM spend_events WHERE outcome = 'success' LIMIT 1",
        )
        .fetch_optional(&pool)
        .await
        .ok()
        .flatten();
        if let Some(r) = row {
            break r;
        }
        if started.elapsed() >= std::time::Duration::from_millis(1000) {
            panic!("no success audit row appeared after stream close");
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    let (outcome, input_tokens, output_tokens) = row;
    assert_eq!(outcome, "success");
    assert_eq!(input_tokens, Some(13));
    assert_eq!(output_tokens, Some(42));
}

#[tokio::test]
async fn anthropic__streaming_with_missing_message_delta_still_audits_as_success() {
    // Regression: when a 2xx SSE upstream closes without delivering a
    // `message_delta` event (premature close, parser miss), the post-stream
    // audit row must still record `Outcome::Success` with input/output =
    // None. This mirrors the buffered branch's behavior and keeps streaming
    // and buffered observations consistent.
    let sse_body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"model\":\"claude-3-5-sonnet-20241022\",\"usage\":{\"input_tokens\":7,\"output_tokens\":0}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"par\"}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );

    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(sse_body.as_bytes().to_vec(), "text/event-stream"),
        )
        .mount(&upstream)
        .await;

    let (proxy_state, pool) = proxy_state_with_pool(upstream.uri()).await;
    let app = build_router(proxy_state);

    let body = serde_json::json!({
        "model": "claude-3-5-sonnet-20241022",
        "stream": true,
        "max_tokens": 100,
        "messages": [{"role":"user","content":"hi"}]
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-stream-2")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _ = resp.into_body().collect().await.unwrap().to_bytes();

    // The finalizer waits up to 120s for usage; with no `message_delta`
    // the receiver yields `None` only when `side_tx` is dropped (stream
    // EOF). Allow up to 1s for the audit row to land.
    let started = std::time::Instant::now();
    let row = loop {
        let r: Option<(String, Option<i64>, Option<i64>)> = sqlx::query_as(
            "SELECT outcome, input_tokens, output_tokens FROM spend_events WHERE outcome = 'success' LIMIT 1",
        )
        .fetch_optional(&pool)
        .await
        .ok()
        .flatten();
        if let Some(r) = r {
            break r;
        }
        if started.elapsed() >= std::time::Duration::from_millis(1500) {
            panic!("expected success audit row after stream close without message_delta");
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    let (outcome, input_tokens, output_tokens) = row;
    assert_eq!(outcome, "success");
    assert_eq!(input_tokens, None);
    assert_eq!(output_tokens, None);
}

#[tokio::test]
async fn anthropic__upstream_unreachable_emits_audit_row() {
    // upstream_anthropic points at 127.0.0.1:1 — connection refused → BAD_GATEWAY
    let (proxy_state, pool) = proxy_state_with_pool("http://127.0.0.1:1".into()).await;
    let app = build_router(proxy_state);

    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}],"max_tokens":10}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-unreachable-audit")
        .body(Body::from(body))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 502);

    let row = wait_for_outcome(&pool, "upstream_unreachable", std::time::Duration::from_millis(300))
        .await
        .expect("upstream_unreachable audit row should be written after 502");
    let (outcome, decision, _binding_caps) = row;
    assert_eq!(outcome, "upstream_unreachable");
    assert_eq!(decision, "allowed");
}

// --- Phase 5: mid-stream kill-switch cancellation ---------------------------

/// Spin up a minimal axum server that emits `chunk_count` SSE chunks, each
/// separated by `delay`, so the stream takes much longer than our kill-switch
/// fire time. Returns the bound address as a `http://...` URL.
async fn spawn_slow_sse_upstream(chunk_count: usize, delay: std::time::Duration) -> String {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use axum::routing::post;
    use futures_util::stream;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let app = axum::Router::new().route(
        "/v1/messages",
        post(move || async move {
            let events = stream::unfold(0usize, move |i| async move {
                if i >= chunk_count {
                    return None;
                }
                tokio::time::sleep(delay).await;
                let data = format!("data: {{\"type\":\"content_block_delta\",\"index\":{i},\"delta\":{{\"type\":\"text_delta\",\"text\":\"x\"}}}}\n\n");
                Some((Ok::<Event, std::convert::Infallible>(Event::default().data(data)), i + 1))
            });
            Sse::new(events).keep_alive(KeepAlive::default())
        }),
    );

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    format!("http://127.0.0.1:{}", addr.port())
}

#[tokio::test]
async fn anthropic__streaming_kill_switch_aborts_within_250ms_and_audits_kill_switched() {
    // 100 chunks at 50ms each = 5s total; the kill-switch fires after 100ms,
    // so the stream should abort after ~2 chunks and well within 250ms+margin.
    let upstream_url = spawn_slow_sse_upstream(100, std::time::Duration::from_millis(50)).await;

    let (proxy_state, pool) = proxy_state_with_pool(upstream_url).await;
    let kill_switch = proxy_state.kill_switch.clone();

    let agent_id = spendwall_core::AgentId::parse("agent-stream-kill").unwrap();
    // Pre-register the token so cancel() finds it.
    let _token = kill_switch.token_for(&agent_id);

    let app = build_router(proxy_state);

    let body = serde_json::json!({
        "model": "claude-3-5-sonnet-20241022",
        "stream": true,
        "max_tokens": 100,
        "messages": [{"role":"user","content":"hi"}]
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-stream-kill")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();

    // Cancel after 100ms.
    let ks = kill_switch.clone();
    let aid = agent_id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        ks.cancel(&aid, "test-kill".into());
    });

    let started = std::time::Instant::now();
    let resp = app.oneshot(req).await.unwrap();
    let _ = resp.into_body().collect().await.unwrap().to_bytes();
    let elapsed = started.elapsed();

    assert!(elapsed < std::time::Duration::from_millis(350), "p99 mid-stream cancel target: {elapsed:?}");

    // Wait for the post-stream audit row with outcome = kill_switched.
    let row = wait_for_outcome(&pool, "kill_switched", std::time::Duration::from_millis(500))
        .await
        .expect("kill_switched audit row should appear after mid-stream cancel");
    let (outcome, decision, _binding_caps) = row;
    assert_eq!(outcome, "kill_switched");
    assert_eq!(decision, "kill_switched");
}

// --- Consume-later enforcement (T49) ---------------------------------------

async fn seed_armed_grant(pool: &sqlx::SqlitePool, id: &str, agent: &str, cents: i64) {
    let row = spendwall_audit::approvals::ApprovalRow {
        id: id.into(),
        created_at: chrono::Utc::now(),
        agent_id: agent.into(),
        requested_action: "pre-approved task".into(),
        estimated_cost_cents: cents,
        justification: None,
        scope_predicate_json: serde_json::to_string(&spendwall_core::ScopePredicate {
            agent_id: Some(agent.into()),
            provider: Some("anthropic".into()),
            model_glob: Some("claude-*".into()),
            app: None,
            key_id: None,
            tags: Default::default(),
        })
        .unwrap(),
        ttl_seconds: 60,
        expires_at: chrono::Utc::now() + chrono::Duration::seconds(60),
        valid_for_seconds: 600,
    };
    spendwall_audit::approvals::insert_pending(pool, &row).await.unwrap();
    spendwall_audit::approvals::mark_resolved(
        pool,
        id,
        spendwall_audit::approvals::ResolveAction::Granted,
        None,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn matching_grant_skips_hold_and_forwards() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id":"msg_consumed", "usage":{"input_tokens":1,"output_tokens":1}
        })))
        .mount(&upstream)
        .await;

    // Tiny-TTL state: if the proxy wrongly holds, the request times out (504)
    // instead of forwarding, so a pass proves the hold was skipped.
    let (state, pool) =
        approval_required_state_with_ttl(upstream.uri(), std::time::Duration::from_millis(200)).await;
    seed_armed_grant(&pool, "swa_pg1", "agent-app", 100_000).await;
    let app = build_router(state);

    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-app")
        .body(Body::from(body))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "grant must authorize without a hold");

    // The grant was drawn down, no pending row ever appeared, and a
    // consumption row attributes the draw.
    assert!(first_pending_id(&pool).await.is_none());
    let (remaining, status): (Option<i64>, String) =
        sqlx::query_as("SELECT remaining_cents, status FROM approvals WHERE id='swa_pg1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "granted");
    assert!(remaining.unwrap() < 100_000, "draw decremented the budget");
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM approval_consumptions WHERE approval_id='swa_pg1' AND source='proxy' AND request_id IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn inline_grant_is_self_consumed() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id":"msg_inline", "usage":{"input_tokens":1,"output_tokens":1}
        })))
        .mount(&upstream)
        .await;

    let (state, pool) =
        approval_required_state_with_ttl(upstream.uri(), std::time::Duration::from_secs(5)).await;
    let app = build_router(state);
    let pool_for_grant = pool.clone();
    tokio::spawn(async move {
        for _ in 0..200 {
            if let Some(id) = first_pending_id(&pool_for_grant).await {
                spendwall_audit::approvals::mark_resolved(
                    &pool_for_grant,
                    &id,
                    spendwall_audit::approvals::ResolveAction::Granted,
                    None,
                )
                .await
                .unwrap();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    });

    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-app")
        .body(Body::from(body))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // The inline grant must NOT linger as a drainable standing grant.
    let (status, remaining): (String, Option<i64>) =
        sqlx::query_as("SELECT status, remaining_cents FROM approvals ORDER BY created_at DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "consumed", "inline grant self-consumes");
    assert_eq!(remaining, Some(0));
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM approval_consumptions WHERE source='inline_hold'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn inline_predicate_round_trips_model_glob() {
    // Regression for the latent "model" vs "model_glob" key mismatch: the
    // predicate stored by an inline hold must deserialize with its model
    // constraint intact.
    let upstream = MockServer::start().await;
    let (state, pool) =
        approval_required_state_with_ttl(upstream.uri(), std::time::Duration::from_millis(200)).await;
    let app = build_router(state);

    let body = r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-app")
        .body(Body::from(body))
        .unwrap();
    let _ = app.oneshot(req).await.unwrap(); // times out (no human) — row remains

    let (scope_json,): (String,) =
        sqlx::query_as("SELECT scope_predicate FROM approvals ORDER BY created_at DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    let pred: spendwall_core::ScopePredicate = serde_json::from_str(&scope_json).unwrap();
    assert_eq!(pred.model_glob.as_deref(), Some("claude-3-5-sonnet-20241022"));
    assert_eq!(pred.provider.as_deref(), Some("anthropic"));
}
