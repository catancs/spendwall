use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;
use std::path::Path;
use std::str::FromStr;

pub type AuditPool = SqlitePool;

pub async fn open_pool(path: &Path) -> Result<SqlitePool, sqlx::Error> {
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(5));
    SqlitePoolOptions::new().max_connections(8).connect_with(opts).await
}

/// Open an in-memory SQLite pool suitable for unit tests. Each call returns
/// a fresh database. The pool is capped at 1 connection so all queries see
/// the same in-memory state.
pub async fn open_in_memory() -> Result<SqlitePool, sqlx::Error> {
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")?
        .create_if_missing(true)
        .foreign_keys(true);
    SqlitePoolOptions::new().max_connections(1).connect_with(opts).await
}
