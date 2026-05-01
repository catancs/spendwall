use super::pool::*;
use tempfile::tempdir;

#[tokio::test]
async fn pool_opens_with_wal_and_normal_sync() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("test.db")).await.unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode").fetch_one(&pool).await.unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
    let sync: i64 = sqlx::query_scalar("PRAGMA synchronous").fetch_one(&pool).await.unwrap();
    assert_eq!(sync, 1); // 1 = NORMAL
}

#[tokio::test]
async fn pool_creates_db_file() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("new.db");
    assert!(!path.exists());
    let _ = open_pool(&path).await.unwrap();
    assert!(path.exists());
}
