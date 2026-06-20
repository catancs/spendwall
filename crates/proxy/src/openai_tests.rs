#![allow(non_snake_case)]
use super::server::{build_router, ProxyState};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use spendwall_audit::AuditWriter;
use spendwall_config::schema::{ModelPrice, PricingTable};
use spendwall_config::PricingHandle;
use spendwall_panel::PanelEventSender;
use spendwall_policy::{kill_switch::KillSwitchMap, types::PolicyState, PolicyEngine};
use std::sync::Arc;
use tower::ServiceExt;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Same shape as `state_for` but also returns the SQLite pool so tests can
/// poll for the post-stream audit row. Mirrors `proxy_state_with_pool` in
/// `anthropic_tests.rs`.
async fn state_with_pool(upstream: String) -> (ProxyState, sqlx::SqlitePool) {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let tx = handle.sender();
    std::mem::forget(dir);
    let pricing = PricingTable {
        models: vec![ModelPrice {
            provider: "openai".into(),
            name: "gpt-4o".into(),
            input_cents_per_1m: 250,
            output_cents_per_1m: 1000,
        }],
    };
    let state = ProxyState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(tx),
        kill_switch: KillSwitchMap::new(),
        pricing: PricingHandle::new(pricing),
        upstream_openai: upstream,
        upstream_anthropic: "http://127.0.0.1:1".into(),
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

async fn state_for(upstream: String) -> ProxyState {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let tx = handle.sender();
    std::mem::forget(dir);
    let pricing = PricingTable {
        models: vec![ModelPrice {
            provider: "openai".into(),
            name: "gpt-4o".into(),
            input_cents_per_1m: 250,
            output_cents_per_1m: 1000,
        }],
    };
    ProxyState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(tx),
        kill_switch: KillSwitchMap::new(),
        pricing: PricingHandle::new(pricing),
        upstream_openai: upstream,
        upstream_anthropic: "http://127.0.0.1:1".into(),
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
async fn openai_chat_completions_forwards_and_returns_upstream_body() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "chatcmpl_01",
            "object": "chat.completion",
            "model": "gpt-4o",
            "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}
        })))
        .mount(&upstream)
        .await;

    let app = build_router(state_for(upstream.uri()).await);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("authorization", "Bearer sk-stub")
        .body(Body::from(r#"{"model":"gpt-4o","messages":[{"role":"user","content":"hi"}]}"#))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["id"], "chatcmpl_01");
}

#[tokio::test]
async fn openai_completions_path_forwards() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "model": "gpt-4o",
            "usage": {"prompt_tokens": 1, "completion_tokens": 1}
        })))
        .mount(&upstream)
        .await;
    let app = build_router(state_for(upstream.uri()).await);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/completions")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"model":"gpt-4o","prompt":"hi"}"#))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn openai_responses_path_forwards() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "model": "gpt-4o",
            "usage": {"input_tokens": 1, "output_tokens": 1}
        })))
        .mount(&upstream)
        .await;
    let app = build_router(state_for(upstream.uri()).await);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"model":"gpt-4o","input":"hi"}"#))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn openai__streaming_passes_bytes_and_audits_usage() {
    use sha2::{Digest, Sha256};

    // Mirrors the OpenAI chat-completions SSE wire format with the terminal
    // usage chunk that surfaces only when `stream_options.include_usage: true`
    // is set on the request — the proxy injects this transparently for
    // streaming requests, so the upstream replies with the usage chunk.
    let sse_body = concat!(
        "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
        "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
        "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":17,\"completion_tokens\":4,\"total_tokens\":21}}\n\n",
        "data: [DONE]\n\n",
    );

    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_partial_json(serde_json::json!({
            "stream_options": {"include_usage": true}
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(sse_body.as_bytes().to_vec(), "text/event-stream"),
        )
        .mount(&upstream)
        .await;

    let (proxy_state, pool) = state_with_pool(upstream.uri()).await;
    let app = build_router(proxy_state);

    let body = serde_json::json!({
        "model": "gpt-4o",
        "stream": true,
        "messages": [{"role":"user","content":"hi"}]
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("spendwall-agent", "agent-openai-stream")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get("content-type").unwrap().to_str().unwrap(), "text/event-stream");

    // SHA256 byte-fidelity check — the proxy must not modify SSE bytes.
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
    assert_eq!(input_tokens, Some(17));
    assert_eq!(output_tokens, Some(4));
}
