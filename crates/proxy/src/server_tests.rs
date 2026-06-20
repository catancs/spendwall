use super::server::{build_router, ProxyState};
use axum::body::Body;
use axum::http::Request;
use spendwall_audit::AuditWriter;
use spendwall_config::schema::PricingTable;
use spendwall_config::PricingHandle;
use spendwall_panel::PanelEventSender;
use spendwall_policy::{kill_switch::KillSwitchMap, types::PolicyState, PolicyEngine};
use std::sync::Arc;
use tower::ServiceExt;

async fn test_state() -> ProxyState {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let audit_tx = handle.sender();
    std::mem::forget(dir);
    ProxyState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(audit_tx),
        kill_switch: KillSwitchMap::new(),
        pricing: PricingHandle::new(PricingTable::default()),
        upstream_openai: "http://127.0.0.1:1".into(),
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
async fn proxy_health_endpoint_returns_ok() {
    let app = build_router(test_state().await);
    let req = Request::builder().uri("/proxy/health").body(Body::empty()).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 200);
}
