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

use crate::auth::ResolvedSessionUser;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use spendwall_auth::Role;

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
}
