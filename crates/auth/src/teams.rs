//! Teams: multi-tenant visibility + permission isolation (Tier 2 Phase 2A).
//!
//! A [`TeamStore`] is the SQLite-backed home of the `teams`, `team_members`,
//! and `agent_assignments` tables (migration 20260620130000_teams.sql). It is
//! the data layer only — the HTTP management endpoints live in
//! `spendwall-panel`, and the per-request team resolution
//! (`require_session` → `ResolvedSessionUser.team_ids`) calls
//! [`TeamStore::team_ids_for`].
//!
//! ## Frozen interface (Tier 2 §9 — SSO/2B integration point)
//! The SSO JIT-provisioning path (Phase 2B) calls [`TeamStore::set_memberships`]
//! to reconcile a user's team set from IdP group claims on every login. It is
//! kept public, replace-semantics, and clearly named for exactly that reason.

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

/// One team row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Team {
    pub id: i64,
    pub name: String,
    #[serde(skip)]
    pub created_at: DateTime<Utc>,
    #[serde(skip)]
    pub updated_at: DateTime<Utc>,
}

/// Typed error for [`TeamStore::create_team`], separating the duplicate-name
/// client error from infra failures so callers pick the right HTTP status.
#[derive(Debug)]
pub enum TeamCreateError {
    /// A team with the same name (case-insensitive) already exists.
    DuplicateName,
    /// Any other database or I/O error.
    Other(anyhow::Error),
}

impl std::fmt::Display for TeamCreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TeamCreateError::DuplicateName => write!(f, "team name already exists"),
            TeamCreateError::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for TeamCreateError {}

#[derive(Clone)]
pub struct TeamStore {
    pool: SqlitePool,
}

fn parse_ts(s: &str) -> anyhow::Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(s)?.with_timezone(&Utc))
}

impl TeamStore {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Create a team. Duplicate (case-insensitive) name is a typed client error.
    pub async fn create_team(&self, name: &str) -> Result<Team, TeamCreateError> {
        let now = Utc::now();
        let id = sqlx::query(
            "INSERT INTO teams (name, created_at, updated_at) VALUES (?, ?, ?)",
        )
        .bind(name)
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| {
            if let sqlx::Error::Database(ref db) = e {
                if db.is_unique_violation() {
                    return TeamCreateError::DuplicateName;
                }
            }
            TeamCreateError::Other(e.into())
        })?
        .last_insert_rowid();
        Ok(Team { id, name: name.to_string(), created_at: now, updated_at: now })
    }

    /// All teams, id-ascending.
    pub async fn list_teams(&self) -> anyhow::Result<Vec<Team>> {
        let rows: Vec<(i64, String, String, String)> =
            sqlx::query_as("SELECT id, name, created_at, updated_at FROM teams ORDER BY id ASC")
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter()
            .map(|(id, name, c, u)| {
                Ok(Team { id, name, created_at: parse_ts(&c)?, updated_at: parse_ts(&u)? })
            })
            .collect()
    }

    /// Whether a team id exists. Used by the management endpoints to 404 a
    /// membership/assignment write that names a non-existent team.
    pub async fn team_exists(&self, team_id: i64) -> anyhow::Result<bool> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM teams WHERE id = ?")
            .bind(team_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(n > 0)
    }

    /// Delete a team by id. Cascades to `team_members` and `agent_assignments`
    /// (FK ON DELETE CASCADE). Returns `true` if a row was removed. Existing
    /// `spend_events.team_id` rows are intentionally NOT touched — historical
    /// spend keeps its point-in-time attribution (design §5.3); those rows just
    /// become admin-only (no team will resolve them).
    pub async fn delete_team(&self, team_id: i64) -> anyhow::Result<bool> {
        let n = sqlx::query("DELETE FROM teams WHERE id = ?")
            .bind(team_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(n > 0)
    }

    /// The team ids a user belongs to, ascending. The hot path behind
    /// `require_session` populating `ResolvedSessionUser.team_ids`.
    pub async fn team_ids_for(&self, user_id: i64) -> anyhow::Result<Vec<i64>> {
        let rows: Vec<(i64,)> =
            sqlx::query_as("SELECT team_id FROM team_members WHERE user_id = ? ORDER BY team_id ASC")
                .bind(user_id)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().map(|(t,)| t).collect())
    }

    /// The user ids belonging to a team, ascending. For the admin membership UI.
    pub async fn members_of(&self, team_id: i64) -> anyhow::Result<Vec<i64>> {
        let rows: Vec<(i64,)> =
            sqlx::query_as("SELECT user_id FROM team_members WHERE team_id = ? ORDER BY user_id ASC")
                .bind(team_id)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().map(|(u,)| u).collect())
    }

    /// Add a user to a team (idempotent — a re-add is a no-op via OR IGNORE).
    pub async fn add_member(&self, team_id: i64, user_id: i64) -> anyhow::Result<()> {
        sqlx::query("INSERT OR IGNORE INTO team_members (team_id, user_id) VALUES (?, ?)")
            .bind(team_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Remove a user from a team. Returns `true` if a membership row existed.
    pub async fn remove_member(&self, team_id: i64, user_id: i64) -> anyhow::Result<bool> {
        let n = sqlx::query("DELETE FROM team_members WHERE team_id = ? AND user_id = ?")
            .bind(team_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(n > 0)
    }

    /// Replace a user's ENTIRE team set with `team_ids` (the SSO reconciliation
    /// primitive — Tier 2 §9). Atomic: deletes all of the user's memberships and
    /// re-inserts the given set in one transaction so a concurrent read never
    /// sees a half-applied set. Unknown team ids are silently skipped (the SSO
    /// caller is responsible for having created the teams its claims map to).
    pub async fn set_memberships(&self, user_id: i64, team_ids: &[i64]) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM team_members WHERE user_id = ?")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        for &team_id in team_ids {
            // INSERT … SELECT guards the team FK: a team id that does not exist
            // inserts zero rows rather than erroring the whole transaction.
            sqlx::query(
                "INSERT OR IGNORE INTO team_members (team_id, user_id)
                 SELECT ?, ? WHERE EXISTS (SELECT 1 FROM teams WHERE id = ?)",
            )
            .bind(team_id)
            .bind(user_id)
            .bind(team_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    // ── agent assignments (proxy-path attribution source, §5.3) ──────────────

    /// Assign a spending agent to a team (upsert — re-assign overwrites). This
    /// affects FUTURE proxy-path spend only; historical `spend_events.team_id`
    /// rows keep their point-in-time attribution (design §5.3).
    pub async fn assign_agent(&self, agent_id: &str, team_id: i64) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO agent_assignments (agent_id, team_id) VALUES (?, ?)
             ON CONFLICT(agent_id) DO UPDATE SET team_id = excluded.team_id",
        )
        .bind(agent_id)
        .bind(team_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Remove an agent's team assignment. Returns `true` if a row existed.
    /// Future proxy spend for the agent reverts to unassigned (admin-only).
    pub async fn unassign_agent(&self, agent_id: &str) -> anyhow::Result<bool> {
        let n = sqlx::query("DELETE FROM agent_assignments WHERE agent_id = ?")
            .bind(agent_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(n > 0)
    }

    /// The full agent→team map. Small (one row per assigned agent), loaded into
    /// the audit writer's cache so the proxy ingest path resolves `team_id`
    /// without a per-event query (§5.3).
    pub async fn agent_assignments(&self) -> anyhow::Result<std::collections::HashMap<String, i64>> {
        let rows: Vec<(String, i64)> =
            sqlx::query_as("SELECT agent_id, team_id FROM agent_assignments")
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().collect())
    }
}

#[cfg(test)]
#[path = "teams_tests.rs"]
mod teams_tests;
