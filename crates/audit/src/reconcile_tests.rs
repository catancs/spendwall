#![allow(non_snake_case)]
use crate::migrations::run_migrations;
use crate::pool::open_in_memory;
use crate::reconcile::{
    reconcile_loop, update_actual_cost, FakeReconciler, Reconciler, UsageRecord,
};
use crate::writer_tests as wt;
use crate::{open_pool, AuditWriter};
use chrono::Utc;
use std::sync::Arc;
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;

// ---- backwards-compat tests for Plan-1 `update_actual_cost` ---------------
//
// Plan-3 Phase-6 keeps the original `update_actual_cost` helper alive; these
// guard the existing behavior end-to-end through the writer pipeline.

#[tokio::test]
async fn reconcile_updates_actual_cost() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("r.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    let mut ev = wt::sample_event("a", 100);
    ev.spend.actual_cost_cents = None;
    let req_id = ev.spend.request_id.clone();
    h.send(ev);
    drop(h);
    w.await.unwrap();

    update_actual_cost(&pool, req_id.as_str(), 88).await.unwrap();

    let v: Option<i64> =
        sqlx::query_scalar("SELECT actual_cost_cents FROM spend_events WHERE request_id = ?")
            .bind(req_id.as_str())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(v, Some(88));
}

#[tokio::test]
async fn reconcile_idempotent_on_repeat() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("r.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    let ev = wt::sample_event("a", 100);
    let req_id = ev.spend.request_id.clone();
    h.send(ev);
    drop(h);
    w.await.unwrap();

    update_actual_cost(&pool, req_id.as_str(), 50).await.unwrap();
    update_actual_cost(&pool, req_id.as_str(), 50).await.unwrap();
    let v: Option<i64> =
        sqlx::query_scalar("SELECT actual_cost_cents FROM spend_events WHERE request_id = ?")
            .bind(req_id.as_str())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(v, Some(50));
}

// ---- Phase-6 reconciler trait + scheduling loop --------------------------

#[tokio::test]
async fn reconcile__updates_actual_cost_for_pending_rows_via_fake_provider() {
    let pool = open_in_memory().await.unwrap();
    run_migrations(&pool).await.unwrap();

    sqlx::query(
        r#"INSERT INTO spend_events
            (id, request_id, ts, agent_id, provider, model, source, input_tokens, output_tokens,
             estimated_cost_cents, actual_cost_cents, tags, decision, binding_caps,
             upstream_status, duration_ms, outcome)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
    )
    .bind("req-1")
    .bind("req-1")
    .bind(Utc::now().to_rfc3339())
    .bind("agent-x")
    .bind("anthropic")
    .bind("claude-3-5-sonnet-20241022")
    .bind("proxy")
    .bind(100i64)
    .bind(50i64)
    .bind(75i64)
    .bind(Option::<i64>::None)
    .bind("{}")
    .bind("allowed")
    .bind("[]")
    .bind(200i64)
    .bind(120i64)
    .bind("success")
    .execute(&pool)
    .await
    .unwrap();

    let fake = FakeReconciler::with_records(vec![UsageRecord {
        request_id: "req-1".into(),
        input_tokens: 100,
        output_tokens: 50,
        actual_cost_cents: 80,
    }]);
    let outcome = fake
        .reconcile_window(&pool, Utc::now() - chrono::Duration::hours(1))
        .await
        .unwrap();
    assert_eq!(outcome.rows_updated, 1);
    assert_eq!(outcome.drift_alerts, 0); // 80 vs 75 estimate is 6.7% drift, under 15%.

    let actual: Option<i64> =
        sqlx::query_scalar("SELECT actual_cost_cents FROM spend_events WHERE request_id = 'req-1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(actual, Some(80));
}

#[tokio::test]
async fn reconcile_openai__compares_daemon_total_to_usage_api_and_alerts_on_drift() {
    use crate::reconcile_openai::OpenAIReconciler;
    use wiremock::{matchers, Mock, MockServer, ResponseTemplate};
    let upstream = MockServer::start().await;
    Mock::given(matchers::method("GET"))
        .and(matchers::path("/v1/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"aggregation_timestamp": 1714600000, "total_cost_cents_estimate": 200}]
        })))
        .mount(&upstream)
        .await;

    let pool = open_in_memory().await.unwrap();
    run_migrations(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO spend_events (id,request_id,ts,agent_id,provider,model,source,input_tokens,output_tokens,estimated_cost_cents,actual_cost_cents,tags,decision,binding_caps,upstream_status,duration_ms,outcome) VALUES ('rid','rid',?,?,'openai','gpt-4o','proxy',100,50,150,150,'{}','allowed','[]',200,100,'success')",
    )
    .bind(Utc::now().to_rfc3339())
    .bind("agent-o")
    .execute(&pool)
    .await
    .unwrap();

    let r = OpenAIReconciler::new(upstream.uri(), "sk-fake".into(), 15);
    let outcome = r
        .reconcile_window(&pool, Utc::now() - chrono::Duration::hours(2))
        .await
        .unwrap();
    assert_eq!(outcome.rows_updated, 0);
    assert!(outcome.drift_alerts >= 1, "150 daemon vs 200 upstream = 33% drift, alerts");
}

#[tokio::test]
async fn reconcile_anthropic__flags_rows_older_than_grace_with_null_actual() {
    use crate::reconcile_anthropic::AnthropicReconciler;
    let pool = open_in_memory().await.unwrap();
    run_migrations(&pool).await.unwrap();

    let old_ts = Utc::now() - chrono::Duration::minutes(10);
    sqlx::query(
        r#"INSERT INTO spend_events
            (id, request_id, ts, agent_id, provider, model, source, input_tokens, output_tokens,
             estimated_cost_cents, actual_cost_cents, tags, decision, binding_caps,
             upstream_status, duration_ms, outcome)
            VALUES (?, ?, ?, ?, 'anthropic','claude-3-5-sonnet-20241022','proxy',?,?,?,NULL,'{}','allowed','[]',200,100,'success')"#,
    )
    .bind("old-row")
    .bind("old-row")
    .bind(old_ts.to_rfc3339())
    .bind("agent-a")
    .bind(50i64)
    .bind(20i64)
    .bind(30i64)
    .execute(&pool)
    .await
    .unwrap();

    let r = AnthropicReconciler::new(std::time::Duration::from_secs(300));
    let outcome = r
        .reconcile_window(&pool, Utc::now() - chrono::Duration::hours(1))
        .await
        .unwrap();
    assert_eq!(outcome.rows_updated, 0);
    assert_eq!(outcome.drift_alerts, 1, "old null actual triggers drift alert");
}

#[tokio::test]
async fn reconcile_anthropic__does_not_alert_on_blocked_outcome() {
    use crate::reconcile_anthropic::AnthropicReconciler;
    let pool = open_in_memory().await.unwrap();
    run_migrations(&pool).await.unwrap();

    // Row with outcome = 'cap_blocked' past the grace period and null actual:
    // should NOT be alerted on because no upstream bytes flowed.
    let old_ts = Utc::now() - chrono::Duration::minutes(10);
    sqlx::query(
        r#"INSERT INTO spend_events
            (id, request_id, ts, agent_id, provider, model, source, input_tokens, output_tokens,
             estimated_cost_cents, actual_cost_cents, tags, decision, binding_caps,
             upstream_status, duration_ms, outcome)
            VALUES (?, ?, ?, ?, 'anthropic','claude-3-5-sonnet-20241022','proxy',?,?,?,NULL,'{}','allowed','[]',200,100,'cap_blocked')"#,
    )
    .bind("blocked-row")
    .bind("blocked-row")
    .bind(old_ts.to_rfc3339())
    .bind("agent-a")
    .bind(50i64)
    .bind(20i64)
    .bind(30i64)
    .execute(&pool)
    .await
    .unwrap();

    let r = AnthropicReconciler::new(std::time::Duration::from_secs(300));
    let outcome = r
        .reconcile_window(&pool, Utc::now() - chrono::Duration::hours(1))
        .await
        .unwrap();
    assert_eq!(outcome.drift_alerts, 0, "cap_blocked rows must not fire a drift alert");
}

#[tokio::test]
async fn reconcile__loop_cancels_on_token_cancel_within_50ms() {
    let pool = open_in_memory().await.unwrap();
    run_migrations(&pool).await.unwrap();

    let cancel = CancellationToken::new();
    let cancel2 = cancel.clone();
    let handle = tokio::spawn(async move {
        let providers: Vec<Arc<dyn Reconciler + Send + Sync>> = vec![];
        reconcile_loop(pool, providers, std::time::Duration::from_millis(20), cancel2).await
    });

    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    cancel.cancel();
    let started = std::time::Instant::now();
    handle.await.unwrap();
    assert!(started.elapsed() < std::time::Duration::from_millis(80));
}
