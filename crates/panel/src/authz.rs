//! Tiny RBAC gate for the panel control plane (Tier 2 Phase 1).
//!
//! Per the design spec §6.1 we use **explicit per-handler checks**, not a
//! path-pattern middleware layer: the handlers already read
//! `ResolvedSessionUser`, per-handler checks are greppable, and path matching
//! is brittle. Each mutating handler calls one of these helpers at its top and
//! returns the `Err(Response)` on failure.
//!
//! ## Open mode
//! In `AuthState::Open` (solo loopback, no users) `require_session` inserts no
//! `ResolvedSessionUser`, so handlers receive `None`. That caller is the local
//! single-user admin (M1 behavior) — these helpers treat an **absent** user as
//! authorized, matching the pre-RBAC posture. Once any user exists the panel is
//! in `Login` mode, the extension is always present, and the role is enforced.
//!
//! Team scoping of `member`/`viewer` is Phase 2A; Phase 1 gates on the global
//! role only (`team_ids` is carried but not yet consulted here).

// These guards return `Result<(), Response>` so handlers can `require_*(user)?`
// at their top — the idiomatic axum extractor-guard shape. The `Err` payload is
// an `axum::Response` (~128B), which trips `clippy::result_large_err`; boxing it
// would force every caller to unbox. Allowed module-wide (consistent with how
// `sdk_api` dodges the same lint by returning `Option<Response>` instead).
#![allow(clippy::result_large_err)]

use crate::auth::ResolvedSessionUser;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use spendwall_auth::Role;
use spendwall_audit::TeamScope;

/// The principal extracted by handlers: `Some` in Login mode, `None` in Open
/// mode (no users / loopback). Handlers declare the argument as
/// `user: Option<axum::extract::Extension<ResolvedSessionUser>>` exactly as
/// `approvals::post_resolve` already does.
type Principal<'a> = Option<&'a ResolvedSessionUser>;

fn forbidden(action: &str) -> Response {
    (StatusCode::FORBIDDEN, format!("forbidden: {action}")).into_response()
}

/// Require the caller to be an `admin`. Open-mode (no session) callers pass.
/// admin-only actions: global kill-switch, alerts config, alerts/test, and the
/// SDK/UDS user & session management endpoints.
pub fn require_admin(user: Principal) -> Result<(), Response> {
    match user {
        None => Ok(()), // Open mode: local single admin.
        Some(u) if u.role == Role::Admin => Ok(()),
        Some(_) => Err(forbidden("requires admin role")),
    }
}

/// Require the caller to be `admin` or `member` (i.e. block `viewer`).
/// Open-mode (no session) callers pass. member-or-admin actions: caps,
/// keys, labels, and resolving approvals.
pub fn require_member_or_admin(user: Principal) -> Result<(), Response> {
    match user {
        None => Ok(()), // Open mode: local single admin.
        Some(u) if matches!(u.role, Role::Admin | Role::Member) => Ok(()),
        Some(_) => Err(forbidden("requires member or admin role")),
    }
}

/// The ONE team-visibility filter (Tier 2 §6.2). Every analytics read, the CSV
/// export, and the WS stream derive their scope from this single function so
/// there is exactly one place to audit for a confidentiality leak.
///
/// - Open mode (no session — local single admin) ⇒ `Admin` (sees everything).
/// - `admin` ⇒ `Admin` (all rows, including `team_id IS NULL` / unassigned).
/// - `member`/`viewer` ⇒ `Teams(their team_ids)`; an empty membership set
///   matches NO rows (fail closed), and NULL-team rows are never visible to a
///   non-admin (the `IN` filter excludes NULL).
pub fn spend_scope(user: Principal) -> TeamScope {
    match user {
        None => TeamScope::Admin,                          // Open mode: local single admin.
        Some(u) if u.role == Role::Admin => TeamScope::Admin,
        Some(u) => TeamScope::Teams(u.team_ids.clone()),   // member/viewer: own teams only.
    }
}

/// Whether the caller may MANAGE a resource scoped to `team_id` (caps/keys/
/// labels/approvals/per-agent-kill for that team). Tier 2 §4 / step 7:
/// - admin (or open mode) ⇒ always.
/// - member ⇒ only when `team_id` is one of their teams.
/// - viewer ⇒ never (read-only).
///
/// `team_id` is the team that owns the resource being mutated. `None` means the
/// resource is unassigned (admin-only): a member cannot manage unassigned
/// resources, only an admin can. This is the mutating-side mirror of
/// `spend_scope`'s read-side fail-closed posture.
pub fn require_team_manage(user: Principal, team_id: Option<i64>) -> Result<(), Response> {
    match user {
        None => Ok(()), // Open mode: local single admin.
        Some(u) if u.role == Role::Admin => Ok(()),
        Some(u) if u.role == Role::Member => match team_id {
            Some(t) if u.team_ids.contains(&t) => Ok(()),
            _ => Err(forbidden("not a member of the resource's team")),
        },
        Some(_) => Err(forbidden("requires member or admin role")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(role: Role) -> ResolvedSessionUser {
        ResolvedSessionUser { user_id: 1, role, team_ids: vec![] }
    }

    #[test]
    fn admin_gate() {
        // Open mode (None) and admin pass; member + viewer are blocked.
        assert!(require_admin(None).is_ok());
        assert!(require_admin(Some(&user(Role::Admin))).is_ok());
        assert!(require_admin(Some(&user(Role::Member))).is_err());
        assert!(require_admin(Some(&user(Role::Viewer))).is_err());
    }

    #[test]
    fn member_or_admin_gate() {
        // Open mode (None), admin and member pass; only viewer is blocked.
        assert!(require_member_or_admin(None).is_ok());
        assert!(require_member_or_admin(Some(&user(Role::Admin))).is_ok());
        assert!(require_member_or_admin(Some(&user(Role::Member))).is_ok());
        assert!(require_member_or_admin(Some(&user(Role::Viewer))).is_err());
    }

    fn user_with_teams(role: Role, teams: Vec<i64>) -> ResolvedSessionUser {
        ResolvedSessionUser { user_id: 1, role, team_ids: teams }
    }

    #[test]
    fn spend_scope_admin_sees_all_member_scoped_empty_blocks() {
        // Open mode + admin → unfiltered.
        assert!(matches!(spend_scope(None), TeamScope::Admin));
        assert!(matches!(spend_scope(Some(&user_with_teams(Role::Admin, vec![1, 2]))), TeamScope::Admin));
        // member/viewer → only their teams.
        match spend_scope(Some(&user_with_teams(Role::Member, vec![3, 4]))) {
            TeamScope::Teams(ids) => assert_eq!(ids, vec![3, 4]),
            _ => panic!("member should be team-scoped"),
        }
        // viewer with NO teams → empty set (matches no rows downstream).
        match spend_scope(Some(&user_with_teams(Role::Viewer, vec![]))) {
            TeamScope::Teams(ids) => assert!(ids.is_empty()),
            _ => panic!("viewer should be team-scoped"),
        }
    }

    #[test]
    fn require_team_manage_matrix() {
        // admin + open mode: any team, including unassigned.
        assert!(require_team_manage(None, Some(5)).is_ok());
        assert!(require_team_manage(Some(&user_with_teams(Role::Admin, vec![])), Some(5)).is_ok());
        assert!(require_team_manage(Some(&user_with_teams(Role::Admin, vec![])), None).is_ok());
        // member: only own teams; not other teams; not unassigned.
        let m = user_with_teams(Role::Member, vec![1, 2]);
        assert!(require_team_manage(Some(&m), Some(1)).is_ok());
        assert!(require_team_manage(Some(&m), Some(9)).is_err());
        assert!(require_team_manage(Some(&m), None).is_err());
        // viewer: never.
        let v = user_with_teams(Role::Viewer, vec![1]);
        assert!(require_team_manage(Some(&v), Some(1)).is_err());
    }
}
