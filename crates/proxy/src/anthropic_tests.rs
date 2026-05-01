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
