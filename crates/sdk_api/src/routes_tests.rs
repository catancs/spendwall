use super::routes::{build_router, SdkApiState};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use spendwall_audit::AuditWriter;
use spendwall_policy::{types::PolicyState, PolicyEngine};
use std::sync::Arc;
use tower::ServiceExt;

async fn test_state() -> SdkApiState {
    test_state_with_ratelimits(Vec::new()).await
}

async fn test_state_with_ratelimits(rules: Vec<spendwall_policy::RateLimit>) -> SdkApiState {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    let (_h, handle) = AuditWriter::spawn(pool.clone(), 256);
    let audit_tx = handle.sender();
    std::mem::forget(dir);
    let (stripe_tx, _stripe_rx) = tokio::sync::mpsc::channel(64);
    SdkApiState {
        policy: PolicyEngine::spawn(PolicyState::default()),
        audit_tx: Arc::new(audit_tx),
        bearer: spendwall_auth::new_handle(spendwall_auth::KeyStore::from_tokens(["swk_test".to_string()])),
        pricing: spendwall_config::PricingHandle::default(),
        stripe_secret: String::new(),
        stripe_tx,
        fail_open_on_policy_unavailable: true,
        users: spendwall_auth::UserStore::new(pool.clone()),
        sessions: spendwall_auth::SessionStore::new(pool.clone(), 86400),
        min_password_len: 12,
        pool: pool.clone(),
        events: spendwall_panel::PanelEventSender::new(),
        alerts: Arc::new(spendwall_alerts::AlertDispatcher::new(
            vec![],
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
        rate_limiter: std::sync::Arc::new(spendwall_policy::RateLimiter::new(rules)),
    }
}

#[tokio::test]
async fn policy_check_returns_allowed_when_no_caps_match() {
    let app = build_router(test_state().await);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/policy/check")
        .header("authorization", "Bearer swk_test")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"agent_id":"a1","provider":"openai","model":"gpt-4o","tags":{},"estimated_cost_cents":10}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["decision"], "allowed");
}

#[tokio::test]
async fn policy_check_rejects_missing_bearer() {
    let app = build_router(test_state().await);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/policy/check")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"agent_id":"a1","provider":"openai","model":"gpt-4o","tags":{},"estimated_cost_cents":10}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn policy_check_enforces_key_allow_list() {
    // A key scoped to provider=anthropic must deny an openai request with the
    // __key_scope_denied__ sentinel, and allow an anthropic one.
    let scoped = spendwall_auth::KeyStore::from_toml_str(
        "[[key]]\nid = \"anthropic-only\"\ntoken = \"swk_scoped\"\n[key.scope]\nprovider = \"anthropic\"\n",
    )
    .unwrap();
    let mut s = test_state().await;
    s.bearer = spendwall_auth::new_handle(scoped);
    let app = build_router(s);

    // Out of scope (openai) → blocked by the key.
    let denied = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/policy/check")
                .header("authorization", "Bearer swk_scoped")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"agent_id":"a1","provider":"openai","model":"gpt-4o","tags":{},"estimated_cost_cents":10}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::OK);
    let v: serde_json::Value =
        serde_json::from_slice(&denied.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["decision"], "blocked");
    assert_eq!(v["cap_id"], "__key_scope_denied__");

    // In scope (anthropic) → allowed (no caps configured).
    let allowed = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/policy/check")
                .header("authorization", "Bearer swk_scoped")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"agent_id":"a1","provider":"anthropic","model":"claude-3-5-sonnet","tags":{},"estimated_cost_cents":10}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let v: serde_json::Value =
        serde_json::from_slice(&allowed.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["decision"], "allowed");
}

#[tokio::test]
async fn policy_check_fails_open_returns_allowed_when_engine_dead() {
    // Default behavior: dead policy engine + fail_open=true → daemon
    // returns Allowed with empty caps. Pinned so a future config-default
    // flip from true→false breaks visibly here, not silently in prod.
    let mut s = test_state().await;
    s.policy = PolicyEngine::dead();
    s.fail_open_on_policy_unavailable = true;
    let app = build_router(s);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/policy/check")
        .header("authorization", "Bearer swk_test")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"agent_id":"a1","provider":"openai","model":"gpt-4o","tags":{},"estimated_cost_cents":10}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["decision"], "allowed");
}

#[tokio::test]
async fn policy_check_fails_closed_returns_synthetic_blocked_when_engine_dead() {
    // Operator-opt-in fail-closed: dead engine + fail_open=false →
    // synthesized Blocked with the sentinel cap_id. SDK clients that
    // surface this must NOT then call upstream. The synthetic limit is
    // 0 (no real cap involved) and projected echoes the request size so
    // operators can grep audit rows for blocked-but-no-cap traffic.
    let mut s = test_state().await;
    s.policy = PolicyEngine::dead();
    s.fail_open_on_policy_unavailable = false;
    let app = build_router(s);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/policy/check")
        .header("authorization", "Bearer swk_test")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"agent_id":"a1","provider":"openai","model":"gpt-4o","tags":{},"estimated_cost_cents":42}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    // 200 OK at the HTTP layer — the *decision* says blocked. The SDK
    // is supposed to read decision=blocked, not status code, to know
    // whether to make the upstream call.
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["decision"], "blocked");
    assert_eq!(v["cap_id"], "__policy_unavailable__");
    assert_eq!(v["projected_cents"], 42);
    assert_eq!(v["limit_cents"], 0);
}

#[tokio::test]
async fn health_returns_200_and_ok_when_engine_alive() {
    let app = build_router(test_state().await);
    let req = Request::builder().uri("/v1/health").body(Body::empty()).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["policy_engine"], "ok");
    assert_eq!(v["fail_open_on_policy_unavailable"], true);
    assert!(!v["daemon_version"].as_str().unwrap().is_empty());
}

#[tokio::test]
async fn health_returns_503_and_unavailable_when_engine_dead() {
    // Critical contract: a dead engine MUST surface as 503 from /v1/health
    // regardless of fail_open posture. The fail_open flag governs *request
    // handling*, not health-probe semantics — operators want to know when
    // the daemon is degraded even if it's still answering policy_check
    // calls with synthetic Allowed responses.
    let mut s = test_state().await;
    s.policy = PolicyEngine::dead();
    let app = build_router(s);
    let req = Request::builder().uri("/v1/health").body(Body::empty()).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["policy_engine"], "unavailable");
}

#[tokio::test]
async fn health_reflects_fail_closed_config() {
    let mut s = test_state().await;
    s.fail_open_on_policy_unavailable = false;
    let app = build_router(s);
    let req = Request::builder().uri("/v1/health").body(Body::empty()).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["fail_open_on_policy_unavailable"], false);
}

#[tokio::test]
async fn about_returns_version_and_api_list() {
    let app = build_router(test_state().await);
    let req = Request::builder().uri("/v1/about").body(Body::empty()).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(!v["daemon_version"].as_str().unwrap().is_empty());
    assert!(v["api_versions_supported"].as_array().unwrap().contains(&serde_json::json!("v1")));
}

#[tokio::test]
async fn snapshot_returns_caps_and_running_totals() {
    use spendwall_core::{Action, CapId, ScopePredicate};
    use spendwall_policy::types::Cap;

    let s = test_state().await;
    s.policy
        .replace_state(PolicyState {
            caps: vec![Cap {
                id: CapId::parse("daily").unwrap(),
                action: Action::Block,
                scope: ScopePredicate::default(),
                period: spendwall_policy::types::Period(std::time::Duration::from_secs(86_400)),
                limit_cents: 10_000,
                alert_channels: vec![],
                reset: spendwall_policy::BudgetReset::Rolling,
                team_id: None,
            }],
            kill_switch_global: false,
        })
        .await
        .unwrap();

    let app = build_router(s);
    let req = Request::builder()
        .method("GET")
        .uri("/v1/policy/snapshot")
        .header("authorization", "Bearer swk_test")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["caps"][0]["id"], "daily");
    assert_eq!(v["caps"][0]["limit_cents"], 10_000);
    assert_eq!(v["caps"][0]["used_cents"], 0);
    assert_eq!(v["caps"][0]["remaining_cents"], 10_000);
    assert_eq!(v["caps"][0]["period"], "1d");
    assert_eq!(v["caps"][0]["action"], "block");
}

#[tokio::test]
async fn snapshot_rejects_missing_bearer() {
    let app = build_router(test_state().await);
    let req = Request::builder().uri("/v1/policy/snapshot").body(Body::empty()).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn pricing_lookup_returns_cents_for_known_model() {
    use spendwall_config::schema::{ModelPrice, PricingTable};

    let mut s = test_state().await;
    s.pricing = spendwall_config::PricingHandle::new(PricingTable {
        models: vec![ModelPrice {
            provider: "anthropic".into(),
            name: "claude-3-5-sonnet-20241022".into(),
            input_cents_per_1m: 300,
            output_cents_per_1m: 1500,
        }],
    });
    let app = build_router(s);
    let req = Request::builder()
        .method("GET")
        .uri("/v1/pricing/lookup?provider=anthropic&model=claude-3-5-sonnet-20241022")
        .header("authorization", "Bearer swk_test")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["input_cents_per_1m"], 300);
    assert_eq!(v["output_cents_per_1m"], 1500);
}

#[tokio::test]
async fn pricing_lookup_returns_404_for_unknown_model() {
    let app = build_router(test_state().await);
    let req = Request::builder()
        .method("GET")
        .uri("/v1/pricing/lookup?provider=anthropic&model=claude-future-9000")
        .header("authorization", "Bearer swk_test")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pricing_lookup_rejects_missing_bearer() {
    let app = build_router(test_state().await);
    let req = Request::builder()
        .uri("/v1/pricing/lookup?provider=anthropic&model=claude-3-5-sonnet-20241022")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn spend_observe_returns_204_and_enqueues_event() {
    let s = test_state().await;
    let app = build_router(s.clone());
    let req = Request::builder()
        .method("POST")
        .uri("/v1/spend/observe")
        .header("authorization", "Bearer swk_test")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{
            "agent_id":"a1",
            "provider":"openai",
            "model":"gpt-4o",
            "source":"sdk_python",
            "input_tokens":100,
            "output_tokens":50,
            "estimated_cost_cents":12,
            "actual_cost_cents":11,
            "decision":"allowed",
            "binding_caps":[],
            "tags":{},
            "request_id":"swr_test",
            "duration_ms":250,
            "outcome":"success"
        }"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    // Sleep briefly to let the writer drain.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    // (Full DB-readback assertion happens in the integration test, not here.)
}

// --- Consume-later (T50) ----------------------------------------------------

use spendwall_core::{Action, CapId, ScopePredicate};
use spendwall_policy::types::{Cap, Period};

/// `test_state()` with a single RequireApproval cap (limit 1¢ → any
/// non-zero estimate trips it).
async fn approval_state() -> SdkApiState {
    let mut st = test_state().await;
    st.policy = PolicyEngine::spawn(PolicyState {
        caps: vec![Cap {
            id: CapId::parse("approve-cap").unwrap(),
            scope: ScopePredicate::default(),
            period: Period(std::time::Duration::from_secs(3600)),
            limit_cents: 1,
            action: Action::RequireApproval,
            alert_channels: vec![],
            reset: spendwall_policy::BudgetReset::Rolling,
            team_id: None,
        }],
        kill_switch_global: false,
    });
    st
}

async fn seed_armed_grant(pool: &sqlx::SqlitePool, id: &str, agent: &str, cents: i64) {
    let row = spendwall_audit::approvals::ApprovalRow {
        id: id.into(),
        created_at: chrono::Utc::now(),
        agent_id: agent.into(),
        requested_action: "task".into(),
        estimated_cost_cents: cents,
        justification: None,
        scope_predicate_json: "{}".into(),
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

fn check_req(estimated: i64) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/v1/policy/check")
        .header("authorization", "Bearer swk_test")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"agent_id":"a1","provider":"anthropic","model":"claude-3","tags":{{}},"estimated_cost_cents":{estimated}}}"#
        )))
        .unwrap()
}

#[tokio::test]
async fn policy_check_consumes_matching_grant() {
    let st = approval_state().await;
    let pool = st.pool.clone();
    seed_armed_grant(&pool, "swa_sdk1", "a1", 1000).await;
    let app = build_router(st);

    let resp = app.oneshot(check_req(400)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["decision"], "allowed");
    assert_eq!(v["consumed_approval"]["approval_id"], "swa_sdk1");
    assert_eq!(v["consumed_approval"]["amount_cents"], 400);
    assert_eq!(v["consumed_approval"]["remaining_cents"], 600);
    assert!(v["consumed_approval"]["consumption_id"].as_str().unwrap().starts_with("swc_"));
}

#[tokio::test]
async fn policy_check_without_grant_still_approval_required_without_field() {
    let app = build_router(approval_state().await);
    let resp = app.oneshot(check_req(400)).await.unwrap();
    let v: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["decision"], "approval_required");
    assert!(v.get("consumed_approval").is_none(), "field absent on the wire");
}

#[tokio::test]
async fn exhausted_grant_stops_authorizing() {
    let st = approval_state().await;
    let pool = st.pool.clone();
    seed_armed_grant(&pool, "swa_sdk2", "a1", 500).await;
    let app = build_router(st);

    let r1 = app.clone().oneshot(check_req(500)).await.unwrap();
    let v1: serde_json::Value =
        serde_json::from_slice(&r1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v1["decision"], "allowed");
    assert_eq!(v1["consumed_approval"]["remaining_cents"], 0);

    let r2 = app.oneshot(check_req(100)).await.unwrap();
    let v2: serde_json::Value =
        serde_json::from_slice(&r2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v2["decision"], "approval_required", "budget gone → re-gated");
}

#[tokio::test]
async fn observe_links_consumption_to_event() {
    let st = test_state().await;
    let pool = st.pool.clone();
    seed_armed_grant(&pool, "swa_sdk3", "a1", 500).await;
    spendwall_audit::approvals::insert_consumption(
        &pool,
        &spendwall_audit::approvals::ConsumptionRow {
            id: "swc_link1".into(),
            approval_id: "swa_sdk3".into(),
            request_id: None,
            amount_cents: 100,
            consumed_at: chrono::Utc::now(),
            source: "sdk_check".into(),
        },
    )
    .await
    .unwrap();
    let app = build_router(st);

    let req = Request::builder()
        .method("POST")
        .uri("/v1/spend/observe")
        .header("authorization", "Bearer swk_test")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"agent_id":"a1","provider":"anthropic","model":"claude-3","source":"sdk_ts",
                "input_tokens":1,"output_tokens":1,"estimated_cost_cents":100,
                "decision":"allowed","outcome":"success","request_id":null,
                "upstream_status":null,"duration_ms":null,
                "consumption_id":"swc_link1"}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let rid: (Option<String>,) =
        sqlx::query_as("SELECT request_id FROM approval_consumptions WHERE id='swc_link1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(rid.0.is_some(), "observe backfilled the event link");
}

#[tokio::test]
async fn create_approval_stores_scope_and_validity() {
    let st = test_state().await;
    let pool = st.pool.clone();
    let app = build_router(st);

    // Short TTL → request returns (timeout) quickly; we only care about the row.
    let req = Request::builder()
        .method("POST")
        .uri("/v1/approvals")
        .header("authorization", "Bearer swk_test")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"agent_id":"a1","requested_action":"sweep","estimated_cost_cents":1250,
                "ttl_seconds":1,"provider":"anthropic","model":"claude-*","valid_for_seconds":7200}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let (scope_json, valid_for): (String, i64) = sqlx::query_as(
        "SELECT scope_predicate, valid_for_seconds FROM approvals ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let pred: ScopePredicate = serde_json::from_str(&scope_json).unwrap();
    assert_eq!(pred.agent_id.as_deref(), Some("a1"), "agent always pinned");
    assert_eq!(pred.provider.as_deref(), Some("anthropic"));
    assert_eq!(pred.model_glob.as_deref(), Some("claude-*"));
    assert_eq!(valid_for, 7200);
}

#[tokio::test]
async fn create_approval_rejects_out_of_range_validity() {
    let app = build_router(test_state().await);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/approvals")
        .header("authorization", "Bearer swk_test")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"agent_id":"a1","requested_action":"x","estimated_cost_cents":1,
                "ttl_seconds":1,"valid_for_seconds":999999}"#,
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// --- Advisory anomaly field (T72) -------------------------------------------

/// A warm event_cost baseline: mean ~100¢, small but non-zero std, count well
/// past min_observations (20) — so a 1000¢ estimate is a clear high outlier and
/// a 103¢ estimate is normal.
fn warm_baseline() -> spendwall_anomaly::Baseline {
    let mut b = spendwall_anomaly::Baseline::default();
    for _ in 0..6 {
        for &s in &[100.0, 110.0, 90.0, 105.0, 95.0, 100.0, 108.0, 92.0] {
            b.update(s, 0.3);
        }
    }
    b
}

/// `test_state()` but with an ENABLED anomaly detector pre-seeded with a warm
/// `agent_id=a1` baseline. The default `test_state` fixture ships a DISABLED
/// detector (T70), which would never flag, so the anomaly test needs its own.
async fn anomaly_state() -> SdkApiState {
    let mut st = test_state().await;
    st.anomaly = std::sync::Arc::new(spendwall_anomaly::AnomalyDetector::new(
        spendwall_anomaly::AnomalyCfg::from_parts(true, 0.3, 3.0, 20, std::time::Duration::from_secs(3600)),
    ));
    st.anomaly.set_event_baseline("a1", warm_baseline());
    st
}

#[tokio::test]
async fn policy_check_allowed_includes_anomaly_advisory_for_outlier() {
    // 1000¢ is a clear high outlier vs the agent's ~100¢ baseline → the allowed
    // response carries the advisory `anomaly` object. Advisory only: decision
    // stays `allowed`.
    let app = build_router(anomaly_state().await);
    let resp = app.oneshot(check_req(1000)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["decision"], "allowed");
    assert_eq!(v["anomaly"]["kind"], "cost_outlier");
    assert_eq!(v["anomaly"]["observed_cents"], 1000);
    assert!(v["anomaly"]["z_score"].as_f64().unwrap() > 3.0, "z above sensitivity_k");
}

#[tokio::test]
async fn policy_check_allowed_omits_anomaly_for_normal_estimate() {
    // 103¢ is within the baseline → no outlier → the `anomaly` key is dropped
    // from the wire (skip_serializing_if), so old SDK clients see the old shape.
    let app = build_router(anomaly_state().await);
    let resp = app.oneshot(check_req(103)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["decision"], "allowed");
    assert!(v.get("anomaly").is_none(), "advisory absent on the wire for normal spend");
}

#[tokio::test]
async fn policy_check_disabled_detector_omits_anomaly_even_for_outlier() {
    // The default fixture ships a DISABLED detector: even a 1000¢ outlier must
    // produce no advisory. Pins that `enabled=false` short-circuits before any
    // baseline lookup.
    let st = test_state().await;
    // Seed a warm baseline anyway to prove `enabled=false` (not a cold cache) is
    // what suppresses the advisory. `set_event_baseline` takes `&self`.
    st.anomaly.set_event_baseline("a1", warm_baseline());
    let app = build_router(st);
    let resp = app.oneshot(check_req(1000)).await.unwrap();
    let v: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["decision"], "allowed");
    assert!(v.get("anomaly").is_none(), "disabled detector never flags");
}

#[tokio::test]
async fn policy_check_enforces_rpm_rate_limit() {
    // A global RPM=1 rule: the first check passes, the second is RateLimited.
    let rule = spendwall_policy::RateLimit {
        id: "global-rpm".into(),
        scope: spendwall_core::ScopePredicate::default(),
        window_secs: 60,
        max_requests: Some(1),
        max_tokens: None,
    };
    let app = build_router(test_state_with_ratelimits(vec![rule]).await);

    // First request: allowed (RPM budget of 1 not yet consumed).
    let resp = app.clone().oneshot(check_req(10)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["decision"], "allowed");

    // Second request within the window: refused by the rate limiter.
    let resp = app.clone().oneshot(check_req(10)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "rate-limited check is a 200 with a decision body");
    let v: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["decision"], "rate_limited");
    assert_eq!(v["cap_id"], "global-rpm");
    assert_eq!(v["code"], "rate_limited");
    assert_eq!(v["which"], "requests");
}
