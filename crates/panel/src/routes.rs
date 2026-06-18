use crate::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
pub struct SinceQuery {
    pub since_minutes: Option<i64>,
    pub limit: Option<i64>,
}

fn since_from(q: &SinceQuery) -> chrono::DateTime<Utc> {
    Utc::now() - Duration::minutes(q.since_minutes.unwrap_or(60))
}

pub async fn period_total(State(s): State<AppState>, Query(q): Query<SinceQuery>) -> Json<Value> {
    let total = s.audit.period_total(since_from(&q)).await.unwrap_or(0);
    Json(json!({ "total_cents": total }))
}

pub async fn per_agent(State(s): State<AppState>, Query(q): Query<SinceQuery>) -> Json<Value> {
    let limit = q.limit.unwrap_or(50);
    let rows = s.audit.per_agent(since_from(&q), limit).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

pub async fn recent_non_allowed(State(s): State<AppState>, Query(q): Query<SinceQuery>) -> Json<Value> {
    let limit = q.limit.unwrap_or(200);
    let rows = s.audit.recent_non_allowed(since_from(&q), limit).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

pub async fn per_app(State(s): State<AppState>, Query(q): Query<SinceQuery>) -> Json<Value> {
    let limit = q.limit.unwrap_or(50);
    let rows = s.audit.per_app(since_from(&q), limit).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

pub async fn series(State(s): State<AppState>, Query(q): Query<SinceQuery>) -> Json<Value> {
    let rows = s.audit.period_series(since_from(&q)).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

#[derive(Deserialize)]
pub struct EventsQuery {
    pub since_minutes: Option<i64>,
    pub limit: Option<i64>,
    pub agent: Option<String>,
    pub app: Option<String>,
    pub tag_key: Option<String>,
    pub tag_value: Option<String>,
}

/// `GET /api/spend/events` — per-request rows narrowed by any combination of
/// agent / app / tag over the time window. Powers the Usage drill-down. An
/// absent filter is not applied; no filters means "everything since".
pub async fn spend_events(State(s): State<AppState>, Query(q): Query<EventsQuery>) -> Json<Value> {
    let since = Utc::now() - Duration::minutes(q.since_minutes.unwrap_or(60));
    let limit = q.limit.unwrap_or(200);
    let rows = s
        .audit
        .events_filtered(
            since,
            q.agent.as_deref(),
            q.app.as_deref(),
            q.tag_key.as_deref(),
            q.tag_value.as_deref(),
            limit,
        )
        .await
        .unwrap_or_default();
    Json(json!({ "rows": rows }))
}

/// `GET /api/caps` — the caps currently configured in caps.toml.
pub async fn get_caps(State(s): State<AppState>) -> Json<Value> {
    let caps = spendwall_policy::caps_file::CapsFile::load_from_path(&s.caps_path)
        .map(|f| f.caps)
        .unwrap_or_default();
    Json(json!({ "rows": caps }))
}

/// `POST/PUT /api/caps` — add or replace a cap (matched by id). Validates and
/// writes caps.toml; the daemon's watcher hot-reloads the policy engine.
pub async fn put_cap(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    // Deserialize in-handler (not via a typed extractor) so a bad action/period
    // returns 400 + a usable detail instead of a generic 422 extractor rejection.
    let cap: spendwall_policy::types::Cap = match serde_json::from_value(body) {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_cap", "detail": e.to_string() })),
            )
                .into_response();
        }
    };
    match spendwall_policy::caps_write::upsert_cap(&s.caps_path, &cap) {
        Ok(()) => (StatusCode::OK, Json(json!({ "id": cap.id.as_str() }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_cap", "detail": e.to_string() })))
            .into_response(),
    }
}

/// `DELETE /api/caps/{id}` — remove a cap by id (no-op if absent).
pub async fn delete_cap(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    match spendwall_policy::caps_write::remove_cap(&s.caps_path, &id) {
        Ok(()) => (StatusCode::OK, Json(json!({ "removed": id }))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "write_failed", "detail": e.to_string() })),
        )
            .into_response(),
    }
}

/// `GET /api/kill_switch` — current global flag + the list of stopped agents,
/// so the panel can render toggle state on load.
pub async fn get_kill_switch(State(s): State<AppState>) -> Json<Value> {
    let global = s.policy.snapshot().await.map(|snap| snap.kill_switch_global).unwrap_or(false);
    let agents: Vec<Value> = s
        .kill_switch
        .stopped_agents()
        .into_iter()
        .map(|a| json!({ "agent_id": a.as_str(), "stopped": true }))
        .collect();
    Json(json!({ "global": global, "agents": agents }))
}

/// Body for `POST /api/kill_switch`.
///
/// `scope` is either `"global"` or `"agent:<agent_id>"`.
#[derive(Debug, Deserialize)]
pub struct KillSwitchBody {
    pub scope: String,
    pub on: bool,
    #[serde(default)]
    pub reason: String,
}

/// Dispatch a kill-switch toggle on either the global policy actor or a single
/// agent's cancellation token. CSRF is enforced by the `require_csrf`
/// middleware applied in `server::build_router`, so requests without a valid
/// `x-csrf-token` header never reach this handler.
pub async fn post_kill_switch(State(s): State<AppState>, Json(body): Json<KillSwitchBody>) -> Response {
    if body.scope == "global" {
        if let Err(e) = s.policy.kill_switch_global(body.on, body.reason.clone()).await {
            tracing::error!("kill_switch_global: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "policy actor error").into_response();
        }
        s.events.send(crate::PanelEvent::KillSwitchChanged { on: body.on, reason: body.reason });
        return (StatusCode::OK, Json(json!({ "scope": "global", "on": body.on }))).into_response();
    }

    if let Some(agent_str) = body.scope.strip_prefix("agent:") {
        let agent = match spendwall_core::AgentId::parse(agent_str) {
            Ok(a) => a,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "invalid_agent_id", "detail": e.to_string() })),
                )
                    .into_response();
            }
        };
        if body.on {
            // Ensure a token entry exists before cancelling so a stop sticks for an
            // agent the policy engine hasn't evaluated yet (e.g. stopped pre-emptively
            // from the panel). `cancel` only acts on an existing entry; `token_for`
            // creates one, and a later request reuses the now-cancelled token.
            s.kill_switch.token_for(&agent);
            s.kill_switch.cancel(&agent, body.reason.clone());
        } else {
            s.kill_switch.release(&agent);
        }
        let scope_str = format!("agent:{agent_str}");
        s.events.send(crate::PanelEvent::KillSwitchChanged {
            on: body.on,
            reason: format!("{scope_str} {}", body.reason),
        });
        return (StatusCode::OK, Json(json!({ "scope": scope_str, "on": body.on }))).into_response();
    }

    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "invalid_scope", "detail": format!("unknown scope: {}", body.scope) })),
    )
        .into_response()
}
