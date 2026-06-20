//! User accounts. Tier 2 adds a global RBAC role to each user (admin / member /
//! viewer); pre-Tier-2 users migrate to `admin` (see the rbac_roles migration).

use crate::password;
use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

/// A user's global RBAC role (Tier 2 §4). `admin` runs the whole instance;
/// `member` manages their team's resources; `viewer` is read-only. Team
/// scoping of member/viewer is layered on top in Phase 2A — this enum is just
/// the global tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    Member,
    Viewer,
}

impl Role {
    /// Wire/DB string form. Round-trips with [`Role::parse`].
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Member => "member",
            Role::Viewer => "viewer",
        }
    }

    /// Parse a stored role string. An unknown value fails closed to `Viewer`
    /// (least privilege) rather than panicking — a malformed row must never
    /// grant more access than it claims.
    pub fn parse(s: &str) -> Role {
        match s {
            "admin" => Role::Admin,
            "member" => Role::Member,
            _ => Role::Viewer, // "viewer" + any unknown → least privilege
        }
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Outcome of an atomic last-user-guarded delete.
#[derive(Debug, PartialEq)]
pub enum DeleteOutcome {
    Deleted,
    NotFound,
    WouldOrphanLastUser,
}

/// Typed error returned by [`UserStore::create`].
///
/// Separating duplicate-username (a client error) from all other failures
/// (disk full, DB locked, …) lets callers produce the correct HTTP status
/// without having to downcast through `anyhow::Error`.
#[derive(Debug)]
pub enum CreateError {
    /// A user with the same username (case-insensitive) already exists.
    DuplicateUsername,
    /// Any other database or I/O error.
    Other(anyhow::Error),
}

impl std::fmt::Display for CreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CreateError::DuplicateUsername => write!(f, "username already exists"),
            CreateError::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CreateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CreateError::Other(e) => e.source(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub role: Role,
    /// True for users provisioned by an external IdP via OIDC (Tier 2 §7).
    /// External users have no usable password — a password login against one is
    /// refused. Default `false` for the existing password users.
    pub external: bool,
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
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users").fetch_one(&self.pool).await?;
        Ok(n as u64)
    }

    pub async fn create(&self, username: &str, password: &str, role: Role) -> Result<User, CreateError> {
        let now = Utc::now();
        let hash = password::hash(password).map_err(CreateError::Other)?;
        let id = sqlx::query(
            r#"INSERT INTO users (username, pw_hash, role, created_at, updated_at)
               VALUES (?, ?, ?, ?, ?)"#,
        )
        .bind(username)
        .bind(&hash)
        .bind(role.as_str())
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| {
            if let sqlx::Error::Database(ref db) = e {
                if db.is_unique_violation() {
                    return CreateError::DuplicateUsername;
                }
            }
            CreateError::Other(e.into())
        })?
        .last_insert_rowid();
        Ok(User {
            id,
            username: username.to_string(),
            role,
            external: false,
            created_at: now,
            updated_at: now,
        })
    }

    /// Create a passwordless, externally-provisioned user (OIDC JIT, Tier 2 §7).
    /// `pw_hash` is stored as the empty string (NOT NULL on the column) — it can
    /// never authenticate a password login since `verify("", "")` is false and
    /// `verify_login` dummy-verifies regardless. The `external` flag marks the
    /// row so a password login against it is refused at the HTTP layer.
    pub async fn create_external(&self, username: &str, role: Role) -> Result<User, CreateError> {
        let now = Utc::now();
        let id = sqlx::query(
            r#"INSERT INTO users (username, pw_hash, role, external, created_at, updated_at)
               VALUES (?, '', ?, 1, ?, ?)"#,
        )
        .bind(username)
        .bind(role.as_str())
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| {
            if let sqlx::Error::Database(ref db) = e {
                if db.is_unique_violation() {
                    return CreateError::DuplicateUsername;
                }
            }
            CreateError::Other(e.into())
        })?
        .last_insert_rowid();
        Ok(User {
            id,
            username: username.to_string(),
            role,
            external: true,
            created_at: now,
            updated_at: now,
        })
    }

    pub async fn find_by_username(&self, username: &str) -> anyhow::Result<Option<User>> {
        let row: Option<(i64, String, String, i64, String, String)> = sqlx::query_as(
            r#"SELECT id, username, role, external, created_at, updated_at
               FROM users WHERE username = ? COLLATE NOCASE"#,
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some((id, username, role, external, c, u)) => Ok(Some(User {
                id,
                username,
                role: Role::parse(&role),
                external: external != 0,
                created_at: parse_ts(&c)?,
                updated_at: parse_ts(&u)?,
            })),
            None => Ok(None),
        }
    }

    /// Look up a user by primary-key id (used by `require_session` to resolve
    /// the session's `user_id` into a role on each request).
    pub async fn find_by_id(&self, id: i64) -> anyhow::Result<Option<User>> {
        let row: Option<(i64, String, String, i64, String, String)> = sqlx::query_as(
            r#"SELECT id, username, role, external, created_at, updated_at
               FROM users WHERE id = ?"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some((id, username, role, external, c, u)) => Ok(Some(User {
                id,
                username,
                role: Role::parse(&role),
                external: external != 0,
                created_at: parse_ts(&c)?,
                updated_at: parse_ts(&u)?,
            })),
            None => Ok(None),
        }
    }

    pub async fn list(&self) -> anyhow::Result<Vec<User>> {
        let rows: Vec<(i64, String, String, i64, String, String)> = sqlx::query_as(
            "SELECT id, username, role, external, created_at, updated_at FROM users ORDER BY id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, username, role, external, c, u)| {
                Ok(User {
                    id,
                    username,
                    role: Role::parse(&role),
                    external: external != 0,
                    created_at: parse_ts(&c)?,
                    updated_at: parse_ts(&u)?,
                })
            })
            .collect()
    }

    /// Set a user's global role. Returns `true` if a row was updated (the user
    /// exists), `false` otherwise. Role gating of *who may call this* is the
    /// HTTP layer's job (admin-only).
    pub async fn set_role(&self, username: &str, role: Role) -> anyhow::Result<bool> {
        let n = sqlx::query("UPDATE users SET role = ?, updated_at = ? WHERE username = ? COLLATE NOCASE")
            .bind(role.as_str())
            .bind(Utc::now().to_rfc3339())
            .bind(username)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(n > 0)
    }

    pub async fn set_password(&self, username: &str, password: &str) -> anyhow::Result<bool> {
        let hash = password::hash(password)?;
        let n = sqlx::query("UPDATE users SET pw_hash = ?, updated_at = ? WHERE username = ? COLLATE NOCASE")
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

    /// Atomically delete `username` while refusing to remove the last user.
    ///
    /// Uses a single SQL statement that only matches the row when at least two
    /// users exist, eliminating the TOCTOU race of a separate `count()` query.
    /// After a miss (0 rows affected) a follow-up existence check distinguishes
    /// "last user" from "no such user".
    pub async fn delete_checked(&self, username: &str) -> anyhow::Result<DeleteOutcome> {
        let n = sqlx::query(
            "DELETE FROM users WHERE username = ? COLLATE NOCASE \
             AND (SELECT COUNT(*) FROM users) > 1",
        )
        .bind(username)
        .execute(&self.pool)
        .await?
        .rows_affected();

        if n > 0 {
            return Ok(DeleteOutcome::Deleted);
        }

        // 0 rows affected — distinguish last-user from not-found.
        let exists = self.find_by_username(username).await?.is_some();
        if exists {
            Ok(DeleteOutcome::WouldOrphanLastUser)
        } else {
            Ok(DeleteOutcome::NotFound)
        }
    }

    /// Verify a login. Returns `Some(user)` on success. On unknown user,
    /// runs a dummy bcrypt verify so timing does not reveal account existence.
    ///
    /// External (OIDC-provisioned) users have an empty `pw_hash` and cannot log
    /// in with a password — `password::verify` against an empty/garbage hash is
    /// false, so they fail-closed naturally; we also dummy-verify in that branch
    /// so timing does not reveal that the account is external.
    pub async fn verify_login(&self, username: &str, password: &str) -> anyhow::Result<Option<User>> {
        let row: Option<(i64, String, String, String, i64, String, String)> = sqlx::query_as(
            r#"SELECT id, username, pw_hash, role, external, created_at, updated_at
               FROM users WHERE username = ? COLLATE NOCASE"#,
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some((id, username, pw_hash, role, external, c, u)) => {
                // External accounts have no usable password; refuse without
                // leaking timing (dummy-verify like the unknown-user branch).
                if external != 0 {
                    let _ = password::verify(password, password::dummy_hash());
                    return Ok(None);
                }
                if password::verify(password, &pw_hash) {
                    Ok(Some(User {
                        id,
                        username,
                        role: Role::parse(&role),
                        external: false,
                        created_at: parse_ts(&c)?,
                        updated_at: parse_ts(&u)?,
                    }))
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
        let u = s.create("Alice", "hunter2hunter2", Role::Admin).await.unwrap();
        assert_eq!(u.username, "Alice");
        assert_eq!(u.role, Role::Admin);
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
        s.create("bob", "passwordpassword", Role::Admin).await.unwrap();
        assert!(s.create("BOB", "passwordpassword", Role::Admin).await.is_err());
    }

    #[tokio::test]
    async fn passwd_and_delete() {
        let s = store().await;
        s.create("carol", "oldpasswordxx", Role::Admin).await.unwrap();
        assert!(s.set_password("carol", "newpasswordxx").await.unwrap());
        assert!(s.verify_login("carol", "newpasswordxx").await.unwrap().is_some());
        assert!(s.verify_login("carol", "oldpasswordxx").await.unwrap().is_none());
        assert!(s.delete("carol").await.unwrap());
        assert_eq!(s.count().await.unwrap(), 0);
        assert!(!s.delete("carol").await.unwrap()); // already gone
    }

    #[tokio::test]
    async fn delete_checked_with_two_users_deletes_one() {
        let s = store().await;
        s.create("dave", "passwordpassword", Role::Admin).await.unwrap();
        s.create("eve", "passwordpassword", Role::Admin).await.unwrap();
        assert_eq!(s.count().await.unwrap(), 2);

        // Deleting one of two users succeeds.
        let outcome = s.delete_checked("dave").await.unwrap();
        assert_eq!(outcome, DeleteOutcome::Deleted);
        assert_eq!(s.count().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn delete_checked_last_user_returns_would_orphan() {
        let s = store().await;
        s.create("frank", "passwordpassword", Role::Admin).await.unwrap();
        assert_eq!(s.count().await.unwrap(), 1);

        // Attempting to delete the only user is rejected atomically.
        let outcome = s.delete_checked("frank").await.unwrap();
        assert_eq!(outcome, DeleteOutcome::WouldOrphanLastUser);
        // User must still exist — the row was NOT deleted.
        assert_eq!(s.count().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn delete_checked_nonexistent_user_returns_not_found() {
        let s = store().await;
        s.create("grace", "passwordpassword", Role::Admin).await.unwrap();

        // A username that doesn't exist at all.
        let outcome = s.delete_checked("nobody").await.unwrap();
        assert_eq!(outcome, DeleteOutcome::NotFound);
    }

    #[test]
    fn role_parse_display_roundtrips_and_fails_closed() {
        for r in [Role::Admin, Role::Member, Role::Viewer] {
            assert_eq!(Role::parse(r.as_str()), r);
            assert_eq!(r.to_string(), r.as_str());
        }
        // Unknown / malformed role string → least privilege (Viewer), never a panic.
        assert_eq!(Role::parse("superuser"), Role::Viewer);
        assert_eq!(Role::parse(""), Role::Viewer);
    }

    #[tokio::test]
    async fn create_with_role_and_set_role() {
        let s = store().await;
        let u = s.create("heidi", "passwordpassword", Role::Viewer).await.unwrap();
        assert_eq!(u.role, Role::Viewer);
        // Reads carry the role through.
        assert_eq!(s.find_by_username("heidi").await.unwrap().unwrap().role, Role::Viewer);
        assert_eq!(s.find_by_id(u.id).await.unwrap().unwrap().role, Role::Viewer);
        assert_eq!(s.list().await.unwrap()[0].role, Role::Viewer);
        // Promote and confirm the change is persisted across every read.
        assert!(s.set_role("heidi", Role::Member).await.unwrap());
        assert_eq!(s.find_by_username("heidi").await.unwrap().unwrap().role, Role::Member);
        // set_role on a missing user is a no-op false.
        assert!(!s.set_role("nobody", Role::Admin).await.unwrap());
    }

    /// Upgrade safety (Tier 2 §5.1 / §11): a row inserted the M2 way — WITHOUT a
    /// role column value — must read back as `admin` after migration, proving
    /// existing single-tenant installs keep working with no lockout.
    #[tokio::test]
    async fn legacy_row_without_role_reads_as_admin() {
        let s = store().await;
        // Simulate an M2-shaped insert: bypass `create` and omit `role` so the
        // column's DEFAULT 'admin' is what backfills the value.
        let now = Utc::now().to_rfc3339();
        sqlx::query("INSERT INTO users (username, pw_hash, created_at, updated_at) VALUES (?, ?, ?, ?)")
            .bind("legacy")
            .bind("$2b$dummy")
            .bind(&now)
            .bind(&now)
            .execute(&s.pool)
            .await
            .unwrap();
        let u = s.find_by_username("legacy").await.unwrap().unwrap();
        assert_eq!(u.role, Role::Admin, "M2 users must migrate to admin (no lockout)");
    }
}
