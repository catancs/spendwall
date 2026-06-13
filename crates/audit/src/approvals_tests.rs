use crate::approvals::{
    cas_decrement, expire_granted, expire_stale, get_status, insert_consumption, insert_pending,
    link_consumption_event, list_consumable, list_grants_for_panel, list_pending, mark_resolved, ApprovalRow,
    ConsumptionRow, ResolveAction,
};
use crate::migrations::run_migrations;
use crate::open_pool;
use chrono::{Duration, Utc};
use sqlx::SqlitePool;

async fn test_pool() -> SqlitePool {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    // leak the tempdir so the file outlives this fn for the test's duration
    std::mem::forget(dir);
    pool
}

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
        valid_for_seconds: 600,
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
    insert_pending(&pool, &row_with("swa_002", Utc::now() + Duration::seconds(60))).await.unwrap();
    mark_resolved(&pool, "swa_002", ResolveAction::Granted, None).await.unwrap();
    assert!(
        list_pending(&pool).await.unwrap().is_empty(),
        "granted approvals should not appear in pending list"
    );
    assert_eq!(get_status(&pool, "swa_002").await.unwrap().as_deref(), Some("granted"));
}

#[tokio::test]
async fn mark_resolved_deny_records_denied_status() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    insert_pending(&pool, &row_with("swa_002b", Utc::now() + Duration::seconds(60))).await.unwrap();
    mark_resolved(&pool, "swa_002b", ResolveAction::Denied, None).await.unwrap();
    assert_eq!(get_status(&pool, "swa_002b").await.unwrap().as_deref(), Some("denied"));
}

#[tokio::test]
async fn mark_resolved_is_no_op_on_already_resolved_row() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    insert_pending(&pool, &row_with("swa_002c", Utc::now() + Duration::seconds(60))).await.unwrap();
    mark_resolved(&pool, "swa_002c", ResolveAction::Granted, None).await.unwrap();
    // Second call must not overwrite "granted" with "denied".
    mark_resolved(&pool, "swa_002c", ResolveAction::Denied, None).await.unwrap();
    assert_eq!(get_status(&pool, "swa_002c").await.unwrap().as_deref(), Some("granted"));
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
    assert_eq!(get_status(&pool, "swa_003").await.unwrap().as_deref(), Some("timeout"));
}

#[tokio::test]
async fn expire_stale_leaves_future_pending_alone() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    insert_pending(&pool, &row_with("swa_004", Utc::now() + Duration::seconds(300))).await.unwrap();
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

// --- Consume-later helpers (T47) ----------------------------------------

fn grant_fixture(id: &str, agent: &str, scope_json: &str, cents: i64) -> ApprovalRow {
    ApprovalRow {
        id: id.into(),
        created_at: chrono::Utc::now(),
        agent_id: agent.into(),
        requested_action: "task".into(),
        estimated_cost_cents: cents,
        justification: None,
        scope_predicate_json: scope_json.into(),
        ttl_seconds: 60,
        expires_at: chrono::Utc::now() + chrono::Duration::seconds(60),
        valid_for_seconds: 600,
    }
}

#[tokio::test]
async fn grant_arms_budget_validity_and_resolver() {
    let pool = test_pool().await;
    insert_pending(&pool, &grant_fixture("swa_g1", "a1", "{}", 1000)).await.unwrap();
    mark_resolved(&pool, "swa_g1", ResolveAction::Granted, Some("7")).await.unwrap();

    let row: (Option<i64>, String, Option<String>, String) = sqlx::query_as(
        "SELECT remaining_cents, status, resolver_user_id, expires_at FROM approvals WHERE id='swa_g1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.0, Some(1000), "remaining armed to estimate");
    assert_eq!(row.1, "granted");
    assert_eq!(row.2.as_deref(), Some("7"));
    // expires_at re-armed to ~now+600s (was now+60s)
    let exp = chrono::DateTime::parse_from_rfc3339(&row.3).unwrap();
    let lower = chrono::Utc::now() + chrono::Duration::seconds(500);
    assert!(exp > lower, "expires_at should be re-armed to now+valid_for_seconds");
}

#[tokio::test]
async fn deny_records_resolver_but_arms_nothing() {
    let pool = test_pool().await;
    insert_pending(&pool, &grant_fixture("swa_d1", "a1", "{}", 1000)).await.unwrap();
    mark_resolved(&pool, "swa_d1", ResolveAction::Denied, Some("7")).await.unwrap();
    let row: (Option<i64>, String, Option<String>) =
        sqlx::query_as("SELECT remaining_cents, status, resolver_user_id FROM approvals WHERE id='swa_d1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row.0, None);
    assert_eq!(row.1, "denied");
    assert_eq!(row.2.as_deref(), Some("7"));
}

#[tokio::test]
async fn cas_decrement_draws_and_exhausts() {
    let pool = test_pool().await;
    insert_pending(&pool, &grant_fixture("swa_c1", "a1", "{}", 1000)).await.unwrap();
    mark_resolved(&pool, "swa_c1", ResolveAction::Granted, None).await.unwrap();

    let r1 = cas_decrement(&pool, "swa_c1", 400, Some("req-1")).await.unwrap().unwrap();
    assert_eq!(r1.remaining_cents, 600);
    assert!(!r1.exhausted);

    let r2 = cas_decrement(&pool, "swa_c1", 600, Some("req-2")).await.unwrap().unwrap();
    assert_eq!(r2.remaining_cents, 0);
    assert!(r2.exhausted);

    let row: (String, Option<String>) =
        sqlx::query_as("SELECT status, consumed_by_event_id FROM approvals WHERE id='swa_c1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row.0, "consumed");
    assert_eq!(row.1.as_deref(), Some("req-2"), "exhausting draw's request id");

    // Guard failures return None: over-budget, wrong status.
    assert!(cas_decrement(&pool, "swa_c1", 1, Some("req-3")).await.unwrap().is_none());
}

#[tokio::test]
async fn cas_decrement_rejects_expired_and_unarmed() {
    let pool = test_pool().await;
    // Unarmed legacy row: granted directly in SQL with NULL remaining.
    insert_pending(&pool, &grant_fixture("swa_l1", "a1", "{}", 500)).await.unwrap();
    sqlx::query("UPDATE approvals SET status='granted' WHERE id='swa_l1'").execute(&pool).await.unwrap();
    assert!(cas_decrement(&pool, "swa_l1", 100, None).await.unwrap().is_none());
    assert!(list_consumable(&pool, "a1").await.unwrap().is_empty());

    // Expired grant: armed, then expires_at forced into the past.
    insert_pending(&pool, &grant_fixture("swa_e1", "a1", "{}", 500)).await.unwrap();
    mark_resolved(&pool, "swa_e1", ResolveAction::Granted, None).await.unwrap();
    sqlx::query("UPDATE approvals SET expires_at = ? WHERE id='swa_e1'")
        .bind((chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    assert!(cas_decrement(&pool, "swa_e1", 100, None).await.unwrap().is_none());
}

#[tokio::test]
async fn list_consumable_filters_and_orders_fifo() {
    let pool = test_pool().await;
    for (id, agent) in [("swa_f1", "a1"), ("swa_f2", "a1"), ("swa_f3", "other")] {
        insert_pending(&pool, &grant_fixture(id, agent, "{}", 100)).await.unwrap();
        mark_resolved(&pool, id, ResolveAction::Granted, None).await.unwrap();
    }
    let rows = list_consumable(&pool, "a1").await.unwrap();
    assert_eq!(rows.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), vec!["swa_f1", "swa_f2"]);
    assert_eq!(rows[0].remaining_cents, Some(100));
}

#[tokio::test]
async fn consumption_rows_insert_and_link() {
    let pool = test_pool().await;
    insert_pending(&pool, &grant_fixture("swa_k1", "a1", "{}", 100)).await.unwrap();
    mark_resolved(&pool, "swa_k1", ResolveAction::Granted, None).await.unwrap();
    insert_consumption(
        &pool,
        &ConsumptionRow {
            id: "swc_t1".into(),
            approval_id: "swa_k1".into(),
            request_id: None,
            amount_cents: 40,
            consumed_at: chrono::Utc::now(),
            source: "sdk_check".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(link_consumption_event(&pool, "swc_t1", "req-9").await.unwrap(), 1);
    // Second link is a no-op (request_id already set).
    assert_eq!(link_consumption_event(&pool, "swc_t1", "req-X").await.unwrap(), 0);
    let rid: (Option<String>,) =
        sqlx::query_as("SELECT request_id FROM approval_consumptions WHERE id='swc_t1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rid.0.as_deref(), Some("req-9"));
}

#[tokio::test]
async fn expire_granted_sweeps_only_stale_granted() {
    let pool = test_pool().await;
    insert_pending(&pool, &grant_fixture("swa_x1", "a1", "{}", 100)).await.unwrap();
    mark_resolved(&pool, "swa_x1", ResolveAction::Granted, None).await.unwrap();
    sqlx::query("UPDATE approvals SET expires_at = ? WHERE id='swa_x1'")
        .bind((chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    // A live grant that must survive the sweep.
    insert_pending(&pool, &grant_fixture("swa_x2", "a1", "{}", 100)).await.unwrap();
    mark_resolved(&pool, "swa_x2", ResolveAction::Granted, None).await.unwrap();

    assert_eq!(expire_granted(&pool).await.unwrap(), 1);
    let s1: (String,) =
        sqlx::query_as("SELECT status FROM approvals WHERE id='swa_x1'").fetch_one(&pool).await.unwrap();
    let s2: (String,) =
        sqlx::query_as("SELECT status FROM approvals WHERE id='swa_x2'").fetch_one(&pool).await.unwrap();
    assert_eq!(s1.0, "expired");
    assert_eq!(s2.0, "granted");
}

#[tokio::test]
async fn expire_granted_leaves_legacy_unarmed_rows_alone() {
    let pool = test_pool().await;
    // Legacy M1 shape: granted directly (never armed), expiry long past.
    insert_pending(&pool, &grant_fixture("swa_leg1", "a1", "{}", 100)).await.unwrap();
    sqlx::query("UPDATE approvals SET status='granted', expires_at=? WHERE id='swa_leg1'")
        .bind((chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(expire_granted(&pool).await.unwrap(), 0);
    let s: (String,) =
        sqlx::query_as("SELECT status FROM approvals WHERE id='swa_leg1'").fetch_one(&pool).await.unwrap();
    assert_eq!(s.0, "granted", "legacy unarmed rows are historical records, not budgets");
}

#[tokio::test]
async fn cas_decrement_rejects_non_positive_amounts() {
    let pool = test_pool().await;
    insert_pending(&pool, &grant_fixture("swa_n1", "a1", "{}", 500)).await.unwrap();
    mark_resolved(&pool, "swa_n1", ResolveAction::Granted, None).await.unwrap();

    assert!(cas_decrement(&pool, "swa_n1", -300, None).await.unwrap().is_none());
    assert!(cas_decrement(&pool, "swa_n1", 0, None).await.unwrap().is_none());
    let r: (Option<i64>, String) =
        sqlx::query_as("SELECT remaining_cents, status FROM approvals WHERE id='swa_n1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(r.0, Some(500), "budget must be untouched");
    assert_eq!(r.1, "granted");
}

#[tokio::test]
async fn list_grants_for_panel_returns_active_then_recent_terminal() {
    let pool = test_pool().await;
    insert_pending(&pool, &grant_fixture("swa_p1", "a1", "{}", 100)).await.unwrap();
    mark_resolved(&pool, "swa_p1", ResolveAction::Granted, None).await.unwrap();
    insert_pending(&pool, &grant_fixture("swa_p2", "a1", "{}", 100)).await.unwrap();
    mark_resolved(&pool, "swa_p2", ResolveAction::Granted, None).await.unwrap();
    cas_decrement(&pool, "swa_p2", 100, Some("req-p")).await.unwrap().unwrap(); // → consumed

    let rows = list_grants_for_panel(&pool, 20).await.unwrap();
    let statuses: Vec<&str> = rows.iter().map(|g| g.status.as_str()).collect();
    assert_eq!(statuses, vec!["granted", "consumed"]);
}
