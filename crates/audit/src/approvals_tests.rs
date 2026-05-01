use crate::approvals::{
    expire_stale, get_status, insert_pending, list_pending, mark_resolved, ApprovalRow,
    ResolveAction,
};
use crate::migrations::run_migrations;
use crate::open_pool;
use chrono::{Duration, Utc};

fn row_with(id: &str, expires_at: chrono::DateTime<Utc>) -> ApprovalRow {
    ApprovalRow {
        id: id.into(),
        created_at: Utc::now(),
        agent_id: "agent-1".into(),
        requested_action: "openai/gpt-4o".into(),
        estimated_cost_cents: 500,
        justification: Some("test".into()),
        scope_predicate_json: r#"{"agent_id":"agent-1"}"#.into(),
        ttl_seconds: 300,
        expires_at,
    }
}

#[tokio::test]
async fn insert_then_list_pending_returns_the_row() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let row = row_with("swa_001", Utc::now() + Duration::seconds(300));
    insert_pending(&pool, &row).await.unwrap();
    let pending = list_pending(&pool).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "swa_001");
    assert_eq!(pending[0].agent_id, "agent-1");
    assert_eq!(pending[0].estimated_cost_cents, 500);
}

#[tokio::test]
async fn mark_resolved_grant_clears_from_pending_list() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    insert_pending(&pool, &row_with("swa_002", Utc::now() + Duration::seconds(60)))
        .await
        .unwrap();
    mark_resolved(&pool, "swa_002", ResolveAction::Granted).await.unwrap();
    assert!(
        list_pending(&pool).await.unwrap().is_empty(),
        "granted approvals should not appear in pending list"
    );
    assert_eq!(
        get_status(&pool, "swa_002").await.unwrap().as_deref(),
        Some("granted")
    );
}

#[tokio::test]
async fn mark_resolved_deny_records_denied_status() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    insert_pending(&pool, &row_with("swa_002b", Utc::now() + Duration::seconds(60)))
        .await
        .unwrap();
    mark_resolved(&pool, "swa_002b", ResolveAction::Denied).await.unwrap();
    assert_eq!(
        get_status(&pool, "swa_002b").await.unwrap().as_deref(),
        Some("denied")
    );
}

#[tokio::test]
async fn mark_resolved_is_no_op_on_already_resolved_row() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    insert_pending(&pool, &row_with("swa_002c", Utc::now() + Duration::seconds(60)))
        .await
        .unwrap();
    mark_resolved(&pool, "swa_002c", ResolveAction::Granted).await.unwrap();
    // Second call must not overwrite "granted" with "denied".
    mark_resolved(&pool, "swa_002c", ResolveAction::Denied).await.unwrap();
    assert_eq!(
        get_status(&pool, "swa_002c").await.unwrap().as_deref(),
        Some("granted")
    );
}

#[tokio::test]
async fn expire_stale_marks_overdue_pending_as_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    insert_pending(
        &pool,
        &ApprovalRow {
            created_at: Utc::now() - Duration::seconds(3600),
            ..row_with("swa_003", Utc::now() - Duration::seconds(3540))
        },
    )
    .await
    .unwrap();
    let n = expire_stale(&pool).await.unwrap();
    assert_eq!(n, 1);
    assert!(list_pending(&pool).await.unwrap().is_empty());
    assert_eq!(
        get_status(&pool, "swa_003").await.unwrap().as_deref(),
        Some("timeout")
    );
}

#[tokio::test]
async fn expire_stale_leaves_future_pending_alone() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    insert_pending(&pool, &row_with("swa_004", Utc::now() + Duration::seconds(300)))
        .await
        .unwrap();
    let n = expire_stale(&pool).await.unwrap();
    assert_eq!(n, 0);
    assert_eq!(list_pending(&pool).await.unwrap().len(), 1);
}

#[tokio::test]
async fn get_status_is_none_for_unknown_id() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    assert!(get_status(&pool, "swa_does_not_exist").await.unwrap().is_none());
}
