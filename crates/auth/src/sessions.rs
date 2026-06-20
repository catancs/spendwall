//! Server-side sessions, SQLite-backed (design A1). Opaque 32-byte hex ids.

use chrono::{DateTime, Duration, Utc};
use rand::RngCore;
use sqlx::SqlitePool;

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub user_id: i64,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub id: String,
    pub username: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
}

#[derive(Clone)]
pub struct SessionStore {
    pool: SqlitePool,
    ttl: Duration,
}

fn new_session_id() -> String {
    let mut buf = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

fn parse_ts(s: &str) -> anyhow::Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(s)?.with_timezone(&Utc))
}

impl SessionStore {
    pub fn new(pool: SqlitePool, ttl_secs: i64) -> Self {
        Self { pool, ttl: Duration::seconds(ttl_secs) }
    }

    #[cfg(test)]
    pub fn pool_for_test(&self) -> SqlitePool {
        self.pool.clone()
    }

    pub async fn create(&self, user_id: i64) -> anyhow::Result<Session> {
        let id = new_session_id();
        let now = Utc::now();
        let expires_at = now + self.ttl;
        sqlx::query(
            r#"INSERT INTO sessions (id, user_id, created_at, expires_at, last_seen_at)
               VALUES (?, ?, ?, ?, ?)"#,
        )
        .bind(&id)
        .bind(user_id)
        .bind(now.to_rfc3339())
        .bind(expires_at.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await?;
        Ok(Session { id, user_id, expires_at })
    }

    /// Returns the session if present and unexpired. Throttles `last_seen_at`
    /// updates to at most once per minute. Returns None for missing/expired.
    pub async fn validate(&self, id: &str) -> anyhow::Result<Option<Session>> {
        let row: Option<(i64, String, String)> =
            sqlx::query_as("SELECT user_id, expires_at, last_seen_at FROM sessions WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        let Some((user_id, exp, last_seen)) = row else { return Ok(None) };
        let expires_at = parse_ts(&exp)?;
        let now = Utc::now();
        if now >= expires_at {
            // Opportunistic prune: delete the expired row on discovery (design §3).
            let _ = sqlx::query("DELETE FROM sessions WHERE id = ?").bind(id).execute(&self.pool).await;
            return Ok(None);
        }
        if now - parse_ts(&last_seen)? > Duration::minutes(1) {
            let _ = sqlx::query("UPDATE sessions SET last_seen_at = ? WHERE id = ?")
                .bind(now.to_rfc3339())
                .bind(id)
                .execute(&self.pool)
                .await;
        }
        Ok(Some(Session { id: id.to_string(), user_id, expires_at }))
    }

    pub async fn delete(&self, id: &str) -> anyhow::Result<bool> {
        let n = sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(n > 0)
    }

    pub async fn list(&self) -> anyhow::Result<Vec<SessionInfo>> {
        let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
            r#"SELECT s.id, u.username, s.created_at, s.expires_at, s.last_seen_at
               FROM sessions s JOIN users u ON u.id = s.user_id
               ORDER BY s.created_at DESC"#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, username, c, e, l)| {
                Ok(SessionInfo {
                    id,
                    username,
                    created_at: parse_ts(&c)?,
                    expires_at: parse_ts(&e)?,
                    last_seen_at: parse_ts(&l)?,
                })
            })
            .collect()
    }

    pub async fn prune_expired(&self) -> anyhow::Result<u64> {
        let n = sqlx::query("DELETE FROM sessions WHERE expires_at <= ?")
            .bind(Utc::now().to_rfc3339())
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fixture() -> (crate::UserStore, SessionStore) {
        let dir = tempfile::tempdir().unwrap();
        let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
        spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
        std::mem::forget(dir);
        (crate::UserStore::new(pool.clone()), SessionStore::new(pool, 86400))
    }

    #[tokio::test]
    async fn create_validate_revoke() {
        let (users, sessions) = fixture().await;
        let u = users.create("dave", "passwordpassword", crate::Role::Admin).await.unwrap();
        let sess = sessions.create(u.id).await.unwrap();
        assert_eq!(sess.id.len(), 64); // 32 bytes hex
        assert_eq!(sessions.validate(&sess.id).await.unwrap().unwrap().user_id, u.id);
        assert!(sessions.delete(&sess.id).await.unwrap());
        assert!(sessions.validate(&sess.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn expired_session_is_invalid_and_pruned() {
        let (users, sessions) = fixture().await;
        let u = users.create("erin", "passwordpassword", crate::Role::Admin).await.unwrap();
        // ttl 0 ⇒ created already-expired
        let short = SessionStore::new(sessions.pool_for_test(), 0);
        let sess = short.create(u.id).await.unwrap();
        // validate() must return None AND opportunistically delete the row
        assert!(short.validate(&sess.id).await.unwrap().is_none());
        // Row is already gone: prune_expired finds nothing left to delete
        assert_eq!(
            short.prune_expired().await.unwrap(),
            0,
            "validate() should have already deleted the expired row"
        );
    }

    #[tokio::test]
    async fn list_reports_sessions() {
        let (users, sessions) = fixture().await;
        let u = users.create("frank", "passwordpassword", crate::Role::Admin).await.unwrap();
        sessions.create(u.id).await.unwrap();
        let listed = sessions.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].username, "frank");
    }
}
