//! Admin team-management endpoints (Tier 2 Phase 2A, design §8).
//!
//! All mutations here are ADMIN-ONLY (`require_admin`): creating/deleting teams,
//! editing memberships, and assigning agents are instance-administration, per
//! the §4 capability matrix ("Manage users / teams / SSO config: admin only").
//! The reads (`list_teams`, `members`) are also admin-gated since they surface
//! the full multi-tenant layout.
//!
//! These call straight through to `spendwall_auth::TeamStore`; the panel adds
//! only the HTTP shape + the admin gate.

use crate::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

type SessionExt = Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>;

/// `GET /api/teams` — list all teams (admin).
pub async fn list_teams(State(s): State<AppState>, user: SessionExt) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    match s.teams.list_teams().await {
        Ok(teams) => {
            let rows: Vec<Value> = teams.iter().map(|t| json!({ "id": t.id, "name": t.name })).collect();
            (StatusCode::OK, Json(json!({ "rows": rows }))).into_response()
        }
        Err(e) => internal("list_teams", e),
    }
}

#[derive(Deserialize)]
pub struct CreateTeamBody {
    pub name: String,
}

/// `POST /api/teams` — create a team (admin). 409 on duplicate name.
pub async fn create_team(
    State(s): State<AppState>,
    user: SessionExt,
    Json(body): Json<CreateTeamBody>,
) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    let name = body.name.trim();
    if name.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "empty_name" }))).into_response();
    }
    match s.teams.create_team(name).await {
        Ok(t) => (StatusCode::OK, Json(json!({ "id": t.id, "name": t.name }))).into_response(),
        Err(spendwall_auth::TeamCreateError::DuplicateName) => {
            (StatusCode::CONFLICT, Json(json!({ "error": "duplicate_name" }))).into_response()
        }
        Err(e) => internal("create_team", e),
    }
}

/// `DELETE /api/teams/{id}` — delete a team (admin). Cascades memberships +
/// agent assignments; historical spend rows keep their point-in-time team.
pub async fn delete_team(State(s): State<AppState>, user: SessionExt, Path(id): Path<i64>) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    match s.teams.delete_team(id).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "removed": id }))).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response(),
        Err(e) => internal("delete_team", e),
    }
}

/// `GET /api/teams/{id}/members` — the user ids in a team (admin).
pub async fn list_members(State(s): State<AppState>, user: SessionExt, Path(id): Path<i64>) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    match s.teams.members_of(id).await {
        Ok(ids) => (StatusCode::OK, Json(json!({ "user_ids": ids }))).into_response(),
        Err(e) => internal("list_members", e),
    }
}

#[derive(Deserialize)]
pub struct MemberBody {
    pub user_id: i64,
}

/// `POST /api/teams/{id}/members` — add a user to a team (admin). 404 if the
/// team does not exist.
pub async fn add_member(
    State(s): State<AppState>,
    user: SessionExt,
    Path(id): Path<i64>,
    Json(body): Json<MemberBody>,
) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    match s.teams.team_exists(id).await {
        Ok(false) => {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": "no_such_team" }))).into_response()
        }
        Err(e) => return internal("team_exists", e),
        Ok(true) => {}
    }
    match s.teams.add_member(id, body.user_id).await {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Err(e) => internal("add_member", e),
    }
}

/// `DELETE /api/teams/{id}/members/{user_id}` — remove a user from a team (admin).
pub async fn remove_member(
    State(s): State<AppState>,
    user: SessionExt,
    Path((id, user_id)): Path<(i64, i64)>,
) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    match s.teams.remove_member(id, user_id).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "removed": user_id }))).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response(),
        Err(e) => internal("remove_member", e),
    }
}

/// `GET /api/agent_assignments` — the full agent→team map (admin).
pub async fn list_assignments(State(s): State<AppState>, user: SessionExt) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    match s.teams.agent_assignments().await {
        Ok(map) => {
            let rows: Vec<Value> =
                map.into_iter().map(|(a, t)| json!({ "agent_id": a, "team_id": t })).collect();
            (StatusCode::OK, Json(json!({ "rows": rows }))).into_response()
        }
        Err(e) => internal("list_assignments", e),
    }
}

#[derive(Deserialize)]
pub struct AssignBody {
    pub agent_id: String,
    pub team_id: i64,
}

/// `POST /api/agent_assignments` — assign an agent to a team (admin, upsert).
/// 404 if the team does not exist.
pub async fn assign_agent(
    State(s): State<AppState>,
    user: SessionExt,
    Json(body): Json<AssignBody>,
) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    match s.teams.team_exists(body.team_id).await {
        Ok(false) => {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": "no_such_team" }))).into_response()
        }
        Err(e) => return internal("team_exists", e),
        Ok(true) => {}
    }
    match s.teams.assign_agent(&body.agent_id, body.team_id).await {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Err(e) => internal("assign_agent", e),
    }
}

/// `DELETE /api/agent_assignments/{agent_id}` — unassign an agent (admin).
/// Future proxy spend for the agent reverts to unassigned (admin-only).
pub async fn unassign_agent(
    State(s): State<AppState>,
    user: SessionExt,
    Path(agent_id): Path<String>,
) -> Response {
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    match s.teams.unassign_agent(&agent_id).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "removed": agent_id }))).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response(),
        Err(e) => internal("unassign_agent", e),
    }
}

fn internal(op: &str, e: impl std::fmt::Display) -> Response {
    tracing::error!("{op}: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "internal", "op": op }))).into_response()
}
