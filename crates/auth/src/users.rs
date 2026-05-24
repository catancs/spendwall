//! User accounts. Flat model (design A2): every user is a full admin.

use crate::password;
use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone)]
pub struct UserStore {
    pool: SqlitePool,
}

fn parse_ts(s: &str) -> anyhow::Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(s)?.with_timezone(&Utc))
}

impl UserStore {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn count(&self) -> anyhow::Result<u64> {
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users")
            .fetch_one(&self.pool)
            .await?;
        Ok(n as u64)
    }

    pub async fn create(&self, username: &str, password: &str) -> anyhow::Result<User> {
        let now = Utc::now();
        let hash = password::hash(password)?;
        let id = sqlx::query(
            r#"INSERT INTO users (username, pw_hash, created_at, updated_at)
               VALUES (?, ?, ?, ?)"#,
        )
        .bind(username)
        .bind(&hash)
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await?
        .last_insert_rowid();
        Ok(User { id, username: username.to_string(), created_at: now, updated_at: now })
    }

    pub async fn find_by_username(&self, username: &str) -> anyhow::Result<Option<User>> {
        let row: Option<(i64, String, String, String)> = sqlx::query_as(
            r#"SELECT id, username, created_at, updated_at
               FROM users WHERE username = ? COLLATE NOCASE"#,
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some((id, username, c, u)) => Ok(Some(User {
                id,
                username,
                created_at: parse_ts(&c)?,
                updated_at: parse_ts(&u)?,
            })),
            None => Ok(None),
        }
    }

    pub async fn list(&self) -> anyhow::Result<Vec<User>> {
        let rows: Vec<(i64, String, String, String)> = sqlx::query_as(
            "SELECT id, username, created_at, updated_at FROM users ORDER BY id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, username, c, u)| {
                Ok(User { id, username, created_at: parse_ts(&c)?, updated_at: parse_ts(&u)? })
            })
            .collect()
    }

    pub async fn set_password(&self, username: &str, password: &str) -> anyhow::Result<bool> {
        let hash = password::hash(password)?;
        let n = sqlx::query(
            "UPDATE users SET pw_hash = ?, updated_at = ? WHERE username = ? COLLATE NOCASE",
        )
        .bind(&hash)
        .bind(Utc::now().to_rfc3339())
        .bind(username)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n > 0)
    }

    pub async fn delete(&self, username: &str) -> anyhow::Result<bool> {
        let n = sqlx::query("DELETE FROM users WHERE username = ? COLLATE NOCASE")
            .bind(username)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(n > 0)
    }

    /// Verify a login. Returns `Some(user)` on success. On unknown user,
    /// runs a dummy bcrypt verify so timing does not reveal account existence.
    pub async fn verify_login(&self, username: &str, password: &str) -> anyhow::Result<Option<User>> {
        let row: Option<(i64, String, String, String, String)> = sqlx::query_as(
            r#"SELECT id, username, pw_hash, created_at, updated_at
               FROM users WHERE username = ? COLLATE NOCASE"#,
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some((id, username, pw_hash, c, u)) => {
                if password::verify(password, &pw_hash) {
                    Ok(Some(User { id, username, created_at: parse_ts(&c)?, updated_at: parse_ts(&u)? }))
                } else {
                    Ok(None)
                }
            }
            None => {
                let _ = password::verify(password, password::dummy_hash());
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> UserStore {
        let dir = tempfile::tempdir().unwrap();
        let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
        spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
        std::mem::forget(dir);
        UserStore::new(pool)
    }

    #[tokio::test]
    async fn create_count_find_verify() {
        let s = store().await;
        assert_eq!(s.count().await.unwrap(), 0);
        let u = s.create("Alice", "hunter2hunter2").await.unwrap();
        assert_eq!(u.username, "Alice");
        assert_eq!(s.count().await.unwrap(), 1);

        // case-insensitive lookup
        assert!(s.find_by_username("alice").await.unwrap().is_some());

        // login: right password returns user, wrong returns None
        assert!(s.verify_login("alice", "hunter2hunter2").await.unwrap().is_some());
        assert!(s.verify_login("alice", "nope").await.unwrap().is_none());
        // unknown user returns None (and internally dummy-verifies)
        assert!(s.verify_login("ghost", "whatever").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn duplicate_username_rejected() {
        let s = store().await;
        s.create("bob", "passwordpassword").await.unwrap();
        assert!(s.create("BOB", "passwordpassword").await.is_err());
    }

    #[tokio::test]
    async fn passwd_and_delete() {
        let s = store().await;
        s.create("carol", "oldpasswordxx").await.unwrap();
        assert!(s.set_password("carol", "newpasswordxx").await.unwrap());
        assert!(s.verify_login("carol", "newpasswordxx").await.unwrap().is_some());
        assert!(s.verify_login("carol", "oldpasswordxx").await.unwrap().is_none());
        assert!(s.delete("carol").await.unwrap());
        assert_eq!(s.count().await.unwrap(), 0);
        assert!(!s.delete("carol").await.unwrap()); // already gone
    }
}
