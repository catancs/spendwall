//! Admin user role-management endpoints (Tier 2, closes the RBAC admin gap).
//!
//! `UserStore::set_role` already existed but was reachable only from SSO
//! provisioning and tests — there was NO admin endpoint to list users or assign
//! a `member`/`viewer` role, so a password-only deployment could never demote a
//! user. Teams already had a full admin-management surface (`teams_routes`);
//! roles did not. These two handlers close that asymmetry, mirroring
//! `teams_routes` exactly (same `SessionExt` extractor + `require_admin` gate).
//!
//! Both endpoints are ADMIN-ONLY per the §4 capability matrix ("Manage users /
//! teams / SSO config: admin only").

use crate::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use spendwall_auth::Role;

type SessionExt = Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>;

/// `GET /api/users` — list all users with their role + external flag (admin).
pub async fn list_users(State(s): State<AppState>, user: SessionExt) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    match s.users.list().await {
        Ok(users) => {
            let rows: Vec<Value> = users
                .iter()
                .map(|u| json!({ "username": u.username, "role": u.role.as_str(), "external": u.external }))
                .collect();
            (StatusCode::OK, Json(json!({ "rows": rows }))).into_response()
        }
        Err(e) => internal("list_users", e),
    }
}

#[derive(Deserialize)]
pub struct RoleBody {
    pub role: String,
}

/// `POST /api/users/{username}/role` — set a user's global role (admin). Body
/// `{ "role": "admin|member|viewer" }`. 404 if the user does not exist; 409 if
/// the change would demote the last remaining admin (the instance must always
/// keep at least one admin, or no one could ever manage users again).
pub async fn set_role(
    State(s): State<AppState>,
    user: SessionExt,
    Path(username): Path<String>,
    Json(body): Json<RoleBody>,
) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    // Validate the role string explicitly. `Role::parse` fails closed to Viewer
    // on garbage, which would silently demote — so reject unknown strings up
    // front with a 400 instead of letting a typo strip privileges.
    let new_role = match body.role.as_str() {
        "admin" => Role::Admin,
        "member" => Role::Member,
        "viewer" => Role::Viewer,
        _ => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_role" }))).into_response()
        }
    };

    // Last-admin guard: if this call would move the only remaining admin off the
    // admin role, refuse (409). Compute against the current store: the target
    // must exist and be the sole admin, and the new role must not be admin.
    let users = match s.users.list().await {
        Ok(u) => u,
        Err(e) => return internal("set_role.list", e),
    };
    let target = users.iter().find(|u| u.username.eq_ignore_ascii_case(&username));
    let target = match target {
        Some(t) => t,
        None => return (StatusCode::NOT_FOUND, Json(json!({ "error": "no_such_user" }))).into_response(),
    };
    let admin_count = users.iter().filter(|u| u.role == Role::Admin).count();
    if target.role == Role::Admin && new_role != Role::Admin && admin_count <= 1 {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "last_admin", "detail": "cannot demote the last remaining admin" })),
        )
            .into_response();
    }

    match s.users.set_role(&username, new_role).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "username": username, "role": new_role.as_str() })))
            .into_response(),
        // set_role returns false only when no row matched — the user vanished
        // between the list above and here (rare race); treat as 404.
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({ "error": "no_such_user" }))).into_response(),
        Err(e) => internal("set_role", e),
    }
}

fn internal(op: &str, e: impl std::fmt::Display) -> Response {
    tracing::error!("{op}: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "internal", "op": op }))).into_response()
}
