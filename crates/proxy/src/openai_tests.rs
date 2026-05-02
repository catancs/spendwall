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
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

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
            input_cents_per_1k: 250,
            output_cents_per_1k: 1000,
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
        pool,
        approval_ttl: std::time::Duration::from_secs(300),
        tokenizer: spendwall_config::TokenizerHandle::default(),
        anthropic_count_cfg: crate::anthropic_count::CountConfig {
            client: reqwest::Client::new(),
            usage_base: "http://127.0.0.1:1".into(), // dead — falls back to bytes/4
            timeout: std::time::Duration::from_millis(10),
            api_key: "sk-fake".into(),
        },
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
