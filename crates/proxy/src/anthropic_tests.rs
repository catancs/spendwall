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
use std::sync::Arc;
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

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
            input_cents_per_1k: 300,
            output_cents_per_1k: 1500,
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
        pool,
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
    let body =
        r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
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
            input_cents_per_1k: 300,
            output_cents_per_1k: 1500,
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
        pool,
    };
    let app = build_router(proxy_state);

    let body =
        r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-1")
        .body(Body::from(body))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 402);
    let v: serde_json::Value = serde_json::from_slice(
        &resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    assert_eq!(v["error"]["type"], "spendwall_blocked");
    assert_eq!(v["error"]["cap_id"], "tiny-cap");
}

#[tokio::test]
async fn proxy_aborts_when_per_agent_kill_switch_fires_during_upstream_call() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(std::time::Duration::from_secs(2))
                .set_body_json(serde_json::json!({
                    "id":"msg_x",
                    "usage":{"input_tokens":1,"output_tokens":1}
                })),
        )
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
        pool,
    };
    let app = build_router(state);

    let body =
        r#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}]}"#;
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
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "expected fast cancel, took {elapsed:?}"
    );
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
