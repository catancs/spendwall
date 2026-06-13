use crate::expirer::expirer_loop;
use chrono::{Duration as ChronoDuration, Utc};
use spendwall_audit::approvals::{insert_pending, list_pending, mark_resolved, ApprovalRow, ResolveAction};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn expirer_loop_clears_overdue_approvals() {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    let row = ApprovalRow {
        id: "swa_old".into(),
        created_at: Utc::now() - ChronoDuration::seconds(7200),
        agent_id: "a".into(),
        requested_action: "x".into(),
        estimated_cost_cents: 0,
        justification: None,
        scope_predicate_json: "{}".into(),
        ttl_seconds: 60,
        expires_at: Utc::now() - ChronoDuration::seconds(7140),
        valid_for_seconds: 600,
    };
    insert_pending(&pool, &row).await.unwrap();
    let cancel = CancellationToken::new();
    let pool_for_task = pool.clone();
    let c = cancel.clone();
    let task =
        tokio::spawn(
            async move { expirer_loop(pool_for_task, std::time::Duration::from_millis(50), c).await },
        );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    cancel.cancel();
    let _ = task.await;
    assert!(list_pending(&pool).await.unwrap().is_empty());
}

#[tokio::test]
async fn expirer_loop_returns_promptly_when_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    let cancel = CancellationToken::new();
    let c = cancel.clone();
    // Use a long tick so the only way out is via the cancel branch.
    let task = tokio::spawn(async move { expirer_loop(pool, std::time::Duration::from_secs(60), c).await });
    // Give the loop a moment to enter `select!`, then cancel.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let started = std::time::Instant::now();
    cancel.cancel();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), task)
        .await
        .expect("expirer loop did not stop within 1s of cancel");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "cancel-to-return took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn expirer_loop_leaves_unexpired_pending_alone() {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    let row = ApprovalRow {
        id: "swa_live".into(),
        created_at: Utc::now(),
        agent_id: "a".into(),
        requested_action: "x".into(),
        estimated_cost_cents: 0,
        justification: None,
        scope_predicate_json: "{}".into(),
        ttl_seconds: 600,
        expires_at: Utc::now() + ChronoDuration::seconds(600),
        valid_for_seconds: 600,
    };
    insert_pending(&pool, &row).await.unwrap();
    let cancel = CancellationToken::new();
    let pool_for_task = pool.clone();
    let c = cancel.clone();
    let task =
        tokio::spawn(
            async move { expirer_loop(pool_for_task, std::time::Duration::from_millis(50), c).await },
        );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    cancel.cancel();
    let _ = task.await;
    assert_eq!(list_pending(&pool).await.unwrap().len(), 1);
}

#[tokio::test]
async fn expirer_sweeps_stale_grants_to_expired() {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    let row = ApprovalRow {
        id: "swa_exp".into(),
        created_at: Utc::now(),
        agent_id: "a1".into(),
        requested_action: "t".into(),
        estimated_cost_cents: 100,
        justification: None,
        scope_predicate_json: "{}".into(),
        ttl_seconds: 60,
        expires_at: Utc::now() + ChronoDuration::seconds(60),
        valid_for_seconds: 600,
    };
    insert_pending(&pool, &row).await.unwrap();
    mark_resolved(&pool, "swa_exp", ResolveAction::Granted, None).await.unwrap();
    sqlx::query("UPDATE approvals SET expires_at = ? WHERE id='swa_exp'")
        .bind((Utc::now() - ChronoDuration::seconds(5)).to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();

    let cancel = CancellationToken::new();
    let pool_for_task = pool.clone();
    let c = cancel.clone();
    let task =
        tokio::spawn(
            async move { expirer_loop(pool_for_task, std::time::Duration::from_millis(50), c).await },
        );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    cancel.cancel();
    let _ = task.await;

    let s: (String,) =
        sqlx::query_as("SELECT status FROM approvals WHERE id='swa_exp'").fetch_one(&pool).await.unwrap();
    assert_eq!(s.0, "expired");
}
