use crate::migrations::run_migrations;
use crate::pool::open_pool;
use tempfile::tempdir;

#[tokio::test]
async fn migrations_create_all_tables() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("test.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlx_%' AND name NOT LIKE 'sqlite_%' ORDER BY name"
    ).fetch_all(&pool).await.unwrap();
    assert!(tables.contains(&"spend_events".into()));
    assert!(tables.contains(&"approvals".into()));
    assert!(tables.contains(&"alert_deliveries".into()));
    assert!(tables.contains(&"stripe_wallets".into()));
    assert!(tables.contains(&"anomaly_baselines".into()));
    assert!(tables.contains(&"sessions".into()));
    assert!(tables.contains(&"users".into()));
}

#[tokio::test]
async fn migrations_idempotent_on_rerun() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("test.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    run_migrations(&pool).await.unwrap();
}

#[tokio::test]
async fn alert_deadletter_table_exists_after_migrations() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM alert_deadletter")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}
