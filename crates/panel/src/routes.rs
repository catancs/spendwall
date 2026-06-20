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

// Tier 2 §6.2: every read handler builds its team-visibility filter from the
// session user via the ONE `spend_scope` helper. The `ResolvedSessionUser` is
// absent in Open mode (single local admin) → `spend_scope(None)` = unfiltered.
type SessionExt = Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>;

pub async fn period_total(
    State(s): State<AppState>,
    user: SessionExt,
    Query(q): Query<SinceQuery>,
) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let total = s.audit.period_total(since_from(&q), &scope).await.unwrap_or(0);
    Json(json!({ "total_cents": total }))
}

pub async fn per_agent(
    State(s): State<AppState>,
    user: SessionExt,
    Query(q): Query<SinceQuery>,
) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let limit = q.limit.unwrap_or(50);
    let rows = s.audit.per_agent(since_from(&q), limit, &scope).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

pub async fn recent_non_allowed(
    State(s): State<AppState>,
    user: SessionExt,
    Query(q): Query<SinceQuery>,
) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let limit = q.limit.unwrap_or(200);
    let rows = s.audit.recent_non_allowed(since_from(&q), limit, &scope).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

pub async fn per_app(
    State(s): State<AppState>,
    user: SessionExt,
    Query(q): Query<SinceQuery>,
) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let limit = q.limit.unwrap_or(50);
    let rows = s.audit.per_app(since_from(&q), limit, &scope).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

pub async fn series(State(s): State<AppState>, user: SessionExt, Query(q): Query<SinceQuery>) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let rows = s.audit.period_series(since_from(&q), &scope).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

/// `GET /api/spend/by_model` — successful spend grouped by model, top N.
pub async fn by_model(
    State(s): State<AppState>,
    user: SessionExt,
    Query(q): Query<SinceQuery>,
) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let limit = q.limit.unwrap_or(50);
    let rows = s.audit.per_model(since_from(&q), limit, &scope).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

/// `GET /api/spend/by_provider` — successful spend grouped by provider, top N.
pub async fn by_provider(
    State(s): State<AppState>,
    user: SessionExt,
    Query(q): Query<SinceQuery>,
) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let limit = q.limit.unwrap_or(50);
    let rows = s.audit.per_provider(since_from(&q), limit, &scope).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

/// `GET /api/spend/by_key` — successful spend grouped by virtual-key id, top N.
/// Attribution is read from `tags.key_id` (no dedicated column exists); rows
/// without that tag fold into `"(unattributed)"`. See `AuditQuery::per_key`.
pub async fn by_key(State(s): State<AppState>, user: SessionExt, Query(q): Query<SinceQuery>) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let limit = q.limit.unwrap_or(50);
    let rows = s.audit.per_key(since_from(&q), limit, &scope).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

/// `GET /api/spend/outcomes` — success/error-rate analytics over the window:
/// `{ total, success, blocked, failures: [{ outcome, count }] }`. Fail-soft:
/// a query error yields a zeroed object (mirrors the other read routes).
pub async fn outcomes(
    State(s): State<AppState>,
    user: SessionExt,
    Query(q): Query<SinceQuery>,
) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    match s.audit.outcome_stats(since_from(&q), &scope).await {
        Ok(stats) => Json(json!({
            "total": stats.total,
            "success": stats.success,
            "blocked": stats.blocked,
            "failures": stats.failures,
        })),
        Err(_) => Json(json!({ "total": 0, "success": 0, "blocked": 0, "failures": [] })),
    }
}

/// `GET /api/spend/latency` — TTFT + total-latency percentiles (p50/p90/p99)
/// over the window. Content-free (counts + millisecond numbers only). Fail-soft:
/// a query error yields a zeroed object so the card renders an empty state.
pub async fn latency(
    State(s): State<AppState>,
    user: SessionExt,
    Query(q): Query<SinceQuery>,
) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    match s.audit.latency_percentiles(since_from(&q), &scope).await {
        Ok(p) => Json(json!(p)),
        Err(_) => Json(json!({
            "total_count": 0, "total_p50_ms": null, "total_p90_ms": null, "total_p99_ms": null,
            "ttft_count": 0, "ttft_p50_ms": null, "ttft_p90_ms": null, "ttft_p99_ms": null,
        })),
    }
}

/// One CSV field, RFC-4180-quoted: wrap in double-quotes and double any inner
/// quote when the value contains a comma, quote, CR or LF; otherwise emit it
/// raw. Empty (e.g. NULL columns) emit an empty field.
fn csv_field(v: &str) -> String {
    if v.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

/// `GET /api/spend/export.csv?since_minutes=…&limit=…` — stream `spend_events`
/// in the window as CSV (header + one row per event), newest first.
///
/// This is a READ route, so it sits INSIDE the session/CSRF/access middleware
/// stack exactly like the other `/api/spend/*` GETs (CSRF only gates mutating
/// methods, so a GET passes through; the session guard still applies). The body
/// is built in-memory (capped by `limit`) and returned with a `text/csv`
/// content-type + a `content-disposition: attachment` so browsers download it.
/// Content-free: only the per-request metadata envelope, no tags/bodies.
pub async fn export_csv(
    State(s): State<AppState>,
    user: SessionExt,
    Query(q): Query<SinceQuery>,
) -> Response {
    // Tier 2 §6.2: the CSV export is a read surface like any other — scope it.
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let limit = q.limit.unwrap_or(10_000);
    let rows = s.audit.export_rows(since_from(&q), limit, &scope).await.unwrap_or_default();

    let i64s = |o: Option<i64>| o.map(|n| n.to_string()).unwrap_or_default();
    let mut body = String::from(
        "ts,agent_id,provider,model,decision,outcome,input_tokens,output_tokens,estimated_cost_cents,actual_cost_cents\n",
    );
    for r in rows {
        let cols = [
            csv_field(&r.ts),
            csv_field(&r.agent_id),
            csv_field(&r.provider),
            csv_field(r.model.as_deref().unwrap_or("")),
            csv_field(&r.decision),
            csv_field(&r.outcome),
            i64s(r.input_tokens),
            i64s(r.output_tokens),
            r.estimated_cost_cents.to_string(),
            i64s(r.actual_cost_cents),
        ];
        body.push_str(&cols.join(","));
        body.push('\n');
    }

    (
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (axum::http::header::CONTENT_DISPOSITION, "attachment; filename=\"spendwall-events.csv\""),
        ],
        body,
    )
        .into_response()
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
pub async fn spend_events(
    State(s): State<AppState>,
    user: SessionExt,
    Query(q): Query<EventsQuery>,
) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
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
            &scope,
        )
        .await
        .unwrap_or_default();
    Json(json!({ "rows": rows }))
}

/// `GET /api/caps` — the caps currently configured in caps.toml.
///
/// Tier 2 §6.2: scoped exactly like `get_keys`. Admin/open-mode sees all caps; a
/// non-admin sees only caps whose `team_id` is one of their teams (and never a
/// NULL-team / global cap — admin-only, fail closed).
pub async fn get_caps(State(s): State<AppState>, user: SessionExt) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let visible = |team_id: Option<i64>| match &scope {
        spendwall_audit::TeamScope::Admin => true,
        spendwall_audit::TeamScope::Teams(ids) => team_id.is_some_and(|t| ids.contains(&t)),
    };
    let caps: Vec<_> = spendwall_policy::caps_file::CapsFile::load_from_path(&s.caps_path)
        .map(|f| f.caps)
        .unwrap_or_default()
        .into_iter()
        .filter(|c| visible(c.team_id))
        .collect();
    Json(json!({ "rows": caps }))
}

/// `GET /api/ratelimits` — read-only listing of the configured request/token
/// rate-limit rules from `ratelimits.toml`, for the Rate limits panel card.
/// Read-only: rate-limit rules are edited on disk (the daemon hot-reloads the
/// live limiter). Fail-soft like `get_caps`: a parse/load error yields
/// `{ "rows": [] }` rather than a 500, so a malformed file degrades the card to
/// empty instead of breaking the panel.
pub async fn get_ratelimits(State(s): State<AppState>) -> Json<Value> {
    let rows = spendwall_policy::ratelimits_file::RateLimitsFile::load_from_path(&s.ratelimits_path)
        .map(|f| f.ratelimits)
        .unwrap_or_default();
    Json(json!({ "rows": rows }))
}

/// `GET /api/forecast` — per-cap spend forecast (trailing run-rate +
/// time-to-breach), one row per snapshot cap, in snapshot order. Read-only and
/// derived entirely from the policy snapshot (no extra audit query). Fail-soft:
/// a snapshot error yields `{ "rows": [] }`, mirroring the other read routes.
///
/// Tier 2 §6.2: team-scoped to match `get_caps`. The forecast is computed from
/// the policy SNAPSHOT (which carries no `team_id` — `SerializableCap` is a
/// pinned SDK/MCP wire contract we must not widen), so we derive the set of cap
/// ids the caller may see from the file-backed `caps.toml` (which now carries
/// `team_id`) and keep only forecast rows for those ids. Admin/open-mode sees
/// every row, including snapshot-only synthetic per-key caps; a non-admin only
/// sees caps whose `team_id` is one of their teams (global/None caps and
/// per-key budget caps, which have no caps.toml team, are filtered out —
/// fail-closed, same as the listing).
pub async fn forecast(State(s): State<AppState>, user: SessionExt) -> Json<Value> {
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    // For a non-admin, build the allow-set of cap ids from caps.toml team_ids.
    // For Admin we skip the file read and let every row through.
    let allowed_ids: Option<std::collections::HashSet<String>> = match &scope {
        spendwall_audit::TeamScope::Admin => None,
        spendwall_audit::TeamScope::Teams(ids) => Some(
            spendwall_policy::caps_file::CapsFile::load_from_path(&s.caps_path)
                .map(|f| f.caps)
                .unwrap_or_default()
                .into_iter()
                .filter(|c| c.team_id.is_some_and(|t| ids.contains(&t)))
                .map(|c| c.id.as_str().to_string())
                .collect(),
        ),
    };
    let rows: Vec<spendwall_policy::CapForecast> = match s.policy.snapshot().await {
        Ok(snap) => snap
            .caps
            .iter()
            .filter(|c| allowed_ids.as_ref().is_none_or(|ids| ids.contains(&c.id)))
            .map(|c| {
                // `secs_until_reset` is `Some(..)` only for calendar caps; for
                // those it bounds the `at_risk` horizon to time-until-reset.
                // Rolling caps pass `None`, giving the historical period horizon.
                spendwall_policy::forecast_cap_calendar(
                    &c.id,
                    &c.period,
                    c.limit_cents,
                    c.used_cents,
                    c.remaining_cents,
                    c.secs_until_reset,
                )
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    Json(json!({ "rows": rows }))
}

/// `POST/PUT /api/caps` — add or replace a cap (matched by id). Validates and
/// writes caps.toml; the daemon's watcher hot-reloads the policy engine.
///
/// Tier 2: cap management is team-scoped, mirroring `put_key` exactly. A `member`
/// may create/replace a cap ONLY when its `team_id` is one of their teams — so a
/// member MUST set `team_id` to an own team (an omitted/`None` team is the
/// global/unassigned cap, which is admin-only). On a replace, the member must
/// ALSO own the EXISTING cap's team (resolved from disk), so a member cannot
/// hijack or move another team's cap by reusing its id. `admin` (and open mode)
/// are unrestricted; `viewer` is blocked.
pub async fn put_cap(
    State(s): State<AppState>,
    user: Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>,
    Json(body): Json<Value>,
) -> Response {
    // Tier 2 §4: managing caps is member-or-admin (viewer blocked).
    if let Err(resp) = crate::authz::require_member_or_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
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
    // Tier 2 / step 7: a member may only create/replace a cap scoped to one of
    // their own teams; admin (or open mode) is unrestricted. This blocks a member
    // from creating a global/None (admin-only) cap or another team's cap.
    if let Err(resp) = crate::authz::require_team_manage(user.as_ref().map(|e| &e.0), cap.team_id) {
        return resp;
    }
    // On a REPLACE (id already on disk), also gate on the EXISTING cap's team so a
    // member cannot take over another team's cap — OR a global (`team_id=None`)
    // cap — by reusing its id. We gate on existence, not on `existing_team.is_some()`:
    // a global cap has team `None`, and `require_team_manage(member, None)` is 403,
    // so a member can never seize a global cap. A truly new id skips this (it's a
    // create, already gated above). Mirrors `delete_key`'s resolve-then-gate.
    let existing = spendwall_policy::caps_file::CapsFile::load_from_path(&s.caps_path)
        .ok()
        .and_then(|f| f.caps.into_iter().find(|c| c.id == cap.id));
    if let Some(existing) = existing {
        if let Err(resp) = crate::authz::require_team_manage(user.as_ref().map(|e| &e.0), existing.team_id) {
            return resp;
        }
    }
    match spendwall_policy::caps_write::upsert_cap(&s.caps_path, &cap) {
        Ok(()) => (StatusCode::OK, Json(json!({ "id": cap.id.as_str() }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_cap", "detail": e.to_string() })))
            .into_response(),
    }
}

/// `DELETE /api/caps/{id}` — remove a cap by id (no-op if absent).
pub async fn delete_cap(
    State(s): State<AppState>,
    user: Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>,
    Path(id): Path<String>,
) -> Response {
    // Tier 2 §4: managing caps is member-or-admin (viewer blocked).
    if let Err(resp) = crate::authz::require_member_or_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    // Tier 2 / step 7: a member may only delete a cap in their own team; admin is
    // unrestricted. Resolve the cap's current team from disk and gate on it. An
    // unknown id resolves to None → only an admin may "delete" it (a no-op below).
    // Mirrors `delete_key`'s resolve-then-gate.
    let cap_team = spendwall_policy::caps_file::CapsFile::load_from_path(&s.caps_path)
        .ok()
        .and_then(|f| f.caps.into_iter().find(|c| c.id.as_str() == id).and_then(|c| c.team_id));
    if let Err(resp) = crate::authz::require_team_manage(user.as_ref().map(|e| &e.0), cap_team) {
        return resp;
    }
    match spendwall_policy::caps_write::remove_cap(&s.caps_path, &id) {
        Ok(()) => (StatusCode::OK, Json(json!({ "removed": id }))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "write_failed", "detail": e.to_string() })),
        )
            .into_response(),
    }
}

// ── virtual keys (M4 VK4c) ───────────────────────────────────────────────────

/// `GET /api/keys` — the virtual keys configured in auth.toml, as `KeyView`
/// rows. NEVER includes the token (the secret is shown once at creation only).
/// Anonymous/legacy `[bearer]` keys are excluded — they have no identity to
/// manage from the panel. Like the other read routes this reads the file
/// directly (`KeyStore::load_from_path`), so a read after a panel write sees the
/// new state without waiting on the daemon's `AuthWatcher`.
pub async fn get_keys(State(s): State<AppState>, user: SessionExt) -> Json<Value> {
    let now = Utc::now();
    // Tier 2 §6.2: scope the keys listing. Admin/open-mode sees all keys; a
    // non-admin sees only keys whose `team_id` is one of their teams (and never
    // a NULL-team / unassigned key — admin-only, fail closed).
    let scope = crate::authz::spend_scope(user.as_ref().map(|e| &e.0));
    let visible = |team_id: Option<i64>| match &scope {
        spendwall_audit::TeamScope::Admin => true,
        spendwall_audit::TeamScope::Teams(ids) => team_id.is_some_and(|t| ids.contains(&t)),
    };
    let store = spendwall_auth::KeyStore::load_from_path(&s.auth_path).unwrap_or_default();
    let rows: Vec<Value> = store
        .records()
        .filter(|rec| !rec.anonymous)
        .filter(|rec| visible(rec.team_id))
        .map(|rec| {
            // status: a revoked key is "revoked"; else a past expiry is
            // "expired"; else "active". Mirrors `KeyRecord::is_valid` but
            // distinguishes *why* a key is invalid for the operator's view.
            let status = if rec.revoked_at.is_some() {
                "revoked"
            } else if rec.expires_at.is_some_and(|exp| exp <= now) {
                "expired"
            } else {
                "active"
            };
            let budget = rec
                .budget
                .as_ref()
                .map(|b| json!({ "period": b.period, "limit_cents": b.limit_cents, "action": b.action }));
            json!({
                "id": rec.id,
                "scope": rec.scope,
                "budget": budget,
                "created_at": rec.created_at,
                "expires_at": rec.expires_at,
                "revoked_at": rec.revoked_at,
                "team_id": rec.team_id,
                "status": status,
            })
        })
        .collect();
    Json(json!({ "rows": rows }))
}

/// Body for `POST /api/keys`. `scope` defaults to an unconstrained predicate;
/// `budget`/`expires_at` are optional.
#[derive(Deserialize)]
pub struct CreateKeyBody {
    pub id: String,
    #[serde(default)]
    pub scope: spendwall_core::ScopePredicate,
    #[serde(default)]
    pub budget: Option<spendwall_auth::KeyBudget>,
    #[serde(default)]
    pub expires_at: Option<chrono::DateTime<Utc>>,
    /// Optional team scope (Tier 2 §5.2). When set, spend authenticated by this
    /// key is attributed to this team at ingest. Absent = unassigned (admin-only).
    #[serde(default)]
    pub team_id: Option<i64>,
}

/// `POST /api/keys` — mint a new virtual key (or replace an existing one with the
/// same id). Validates any budget through the policy cap builder so a bad
/// period/action/limit — or an id that cannot form a cap id — is a 400 here
/// rather than a daemon startup failure later. The minted token is returned
/// ONCE in the response and never echoed by any subsequent GET.
pub async fn put_key(
    State(s): State<AppState>,
    user: Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>,
    Json(body): Json<Value>,
) -> Response {
    // Tier 2 §4: managing virtual keys is member-or-admin (viewer blocked).
    if let Err(resp) = crate::authz::require_member_or_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    // Deserialize in-handler (not via a typed extractor) so a malformed body
    // returns 400 + a usable detail instead of a generic 422 rejection.
    let body: CreateKeyBody = match serde_json::from_value(body) {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_key", "detail": e.to_string() })),
            )
                .into_response();
        }
    };

    // Tier 2 §4 / step 7: a member may only mint/replace a key scoped to one of
    // their own teams; admin (or open mode) is unrestricted. This blocks a
    // member from creating a NULL-team (admin-only) key or another team's key.
    if let Err(resp) = crate::authz::require_team_manage(user.as_ref().map(|e| &e.0), body.team_id) {
        return resp;
    }

    // Validate the budget by trying to build the synthetic per-key cap. Catches
    // bad period/action/limit AND a key id that can't form a cap id.
    if let Some(b) = body.budget.as_ref() {
        if let Err(e) = spendwall_policy::key_budget_cap(&body.id, &b.period, b.limit_cents, &b.action) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_key", "detail": e.to_string() })),
            )
                .into_response();
        }
    }

    let token = spendwall_auth::generate_token();
    let rec = spendwall_auth::KeyRecord {
        id: body.id.clone(),
        token: token.clone(),
        scope: body.scope,
        budget: body.budget,
        created_at: Some(Utc::now()),
        expires_at: body.expires_at,
        revoked_at: None,
        team_id: body.team_id,
        anonymous: false,
    };
    match spendwall_auth::upsert_key(&s.auth_path, &rec) {
        Ok(()) => (StatusCode::OK, Json(json!({ "id": body.id, "token": token }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_key", "detail": e.to_string() })))
            .into_response(),
    }
}

/// `DELETE /api/keys/{id}` — soft-revoke a virtual key (stamps `revoked_at`; the
/// record is kept so audit can still attribute its past spend). A 404 if no
/// `[[key]]` carries that id (legacy bearers have no id and cannot be revoked).
pub async fn delete_key(
    State(s): State<AppState>,
    user: Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>,
    Path(id): Path<String>,
) -> Response {
    // Tier 2 §4: revoking virtual keys is member-or-admin (viewer blocked).
    if let Err(resp) = crate::authz::require_member_or_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    // Tier 2 step 7: a member may only revoke a key in their own team. Resolve
    // the key's current team from disk and gate on it; admin is unrestricted.
    // An unknown id resolves to None → only an admin may "revoke" it (404 below).
    let key_team = spendwall_auth::KeyStore::load_from_path(&s.auth_path)
        .ok()
        .and_then(|store| store.records().find(|r| r.id == id).and_then(|r| r.team_id));
    if let Err(resp) = crate::authz::require_team_manage(user.as_ref().map(|e| &e.0), key_team) {
        return resp;
    }
    match spendwall_auth::revoke_key(&s.auth_path, &id, Utc::now()) {
        Ok(()) => (StatusCode::OK, Json(json!({ "revoked": id }))).into_response(),
        Err(spendwall_auth::KeyWriteError::NotFound(_)) => {
            (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "write_failed", "detail": e.to_string() })),
        )
            .into_response(),
    }
}

// ── multi-provider gateway (M6 §9) ───────────────────────────────────────────

/// Serializable view of one pool member's live health, for `GET /api/gateway`.
/// `PoolStatus`/`MemberStatus` (in `spendwall_gateway`) deliberately do NOT
/// derive `Serialize` (the crate is axum/serde-free), so the panel maps them to
/// these local DTOs.
#[derive(serde::Serialize)]
struct MemberStatusView {
    base_url: String,
    weight: u32,
    /// "closed" | "open" | "half_open".
    state: String,
}

/// Serializable view of one pool's live status.
#[derive(serde::Serialize)]
struct PoolStatusView {
    name: String,
    wire: String,
    members: Vec<MemberStatusView>,
}

/// `GET /api/gateway` — the live gateway config plus per-pool member health.
///
/// `config` is the current `GatewayConfig` snapshot (it derives `Serialize`);
/// `pools_status` is the runtime breaker/weight state mapped to local DTOs.
/// `cache_stats` is live counters (entries/hits/misses/hit_rate) when any pool
/// opts into caching, else `null` (the UI renders both).
pub async fn get_gateway(State(s): State<AppState>) -> Json<Value> {
    let config = s.gateway.config();
    let pools_status: Vec<PoolStatusView> = s
        .gateway
        .pools_status()
        .into_iter()
        .map(|p| PoolStatusView {
            name: p.name,
            wire: p.wire,
            members: p
                .members
                .into_iter()
                .map(|m| MemberStatusView { base_url: m.base_url, weight: m.weight, state: m.state })
                .collect(),
        })
        .collect();
    // Content-free cache counters: null when no pool opts into caching, so the
    // UI shows "caching disabled" rather than a misleading row of zeros.
    let cache_stats = match s.gateway.cache_stats() {
        Some(st) => json!({
            "entries": st.entries,
            "hits": st.hits,
            "misses": st.misses,
            "hit_rate": st.hit_rate,
        }),
        None => Value::Null,
    };
    Json(json!({
        "config": config,
        "pools_status": pools_status,
        "cache_stats": cache_stats,
    }))
}

/// `PUT /api/gateway` — validate + hot-swap the gateway config, then persist it.
///
/// Deserialize the body as a `GatewayConfig`, call `reload` (which validates +
/// atomically swaps the in-process routing state), and only on success write
/// the config to `gateway.toml` (0600, like every other side-file). A
/// validation/reload failure is a 400 with a `detail` message; a write failure
/// after a successful in-memory swap is a 500.
pub async fn put_gateway(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    // Deserialize in-handler (not via a typed extractor) so a malformed body
    // returns 400 + a usable detail instead of a generic 422 rejection.
    let cfg: spendwall_gateway::GatewayConfig = match serde_json::from_value(body) {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_gateway", "detail": e.to_string() })),
            )
                .into_response();
        }
    };

    // Validate + hot-swap. A dangling rule pool, bad wire, etc. is a 400.
    if let Err(e) = s.gateway.reload(cfg.clone()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_gateway", "detail": e.to_string() })),
        )
            .into_response();
    }

    // Persist the now-live config to gateway.toml with 0600 perms.
    match write_gateway_toml(&s.gateway_toml_path, &cfg) {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "write_failed", "detail": e.to_string() })),
        )
            .into_response(),
    }
}

/// Serialize a validated `GatewayConfig` to TOML and write it with 0600 perms
/// (owner read/write only), mirroring the side-file secrecy of the other config
/// writers. On Unix the mode is set after the write.
fn write_gateway_toml(path: &std::path::Path, cfg: &spendwall_gateway::GatewayConfig) -> std::io::Result<()> {
    let rendered =
        toml::to_string(cfg).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, rendered.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    {
        // No mode bits on Windows; restrict the gateway config (it may carry
        // provider keys) to the current user via a DACL — the 0600 equivalent.
        spendwall_core::winsec::restrict_file_to_current_user(path)?;
    }
    Ok(())
}

// ── alerts / labels / test-alert (SP4 T2) ────────────────────────────────────

/// `GET /api/config/alerts` — the current `[alerts]` config, MASKED.
///
/// Security: secrets are NEVER echoed. The Slack webhook is reported as a
/// presence bool `has_slack_webhook` (not the string, not any suffix); the
/// email block returns every field EXCEPT `smtp_pass`, replaced by a presence
/// bool `has_smtp_pass`. The UI uses these flags to render "set / not set"
/// without ever receiving the secret.
pub async fn get_alerts(State(s): State<AppState>) -> Json<Value> {
    let alerts =
        spendwall_config::Config::load_from_path(&s.config_path).map(|c| c.alerts).unwrap_or_default();
    let email = alerts.email.as_ref().map(|e| {
        json!({
            "from": e.from,
            "to": e.to,
            "smtp_host": e.smtp_host,
            "smtp_port": e.smtp_port,
            "smtp_user": e.smtp_user,
            "has_smtp_pass": e.smtp_pass.is_some(),
        })
    });
    Json(json!({
        "has_slack_webhook": alerts.slack_webhook.is_some(),
        "has_webhook_url": alerts.webhook_url.is_some(),
        "email": email,
    }))
}

/// `PUT /api/config/alerts` — update the `[alerts]` block of config.toml.
///
/// Secret-merge rule (security-critical): the UI never receives secrets, so it
/// cannot re-send them. We load the CURRENT on-disk `AlertsConfig` first and,
/// for `slack_webhook` and `email.smtp_pass`, KEEP the existing value when the
/// incoming field is absent/null (omitted = keep), and overwrite only when the
/// caller explicitly provides one. Non-secret email fields come from the body.
/// This prevents a save-from-the-panel from blanking a secret it never saw.
pub async fn put_alerts(
    State(s): State<AppState>,
    user: Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>,
    Json(body): Json<Value>,
) -> Response {
    // Tier 2 §4: alerts config (channels/secrets) is admin-only.
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    // Deserialize the incoming partial alerts payload in-handler so a bad body
    // returns 400 + a usable detail instead of a generic 422.
    let incoming: spendwall_config::AlertsConfig = match serde_json::from_value(body) {
        Ok(a) => a,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_alerts", "detail": e.to_string() })),
            )
                .into_response();
        }
    };

    // Load current on-disk alerts to honor the omitted=keep rule for secrets.
    let current =
        spendwall_config::Config::load_from_path(&s.config_path).map(|c| c.alerts).unwrap_or_default();

    let mut merged = incoming;
    // Slack webhook: omitted (None) keeps the existing one.
    if merged.slack_webhook.is_none() {
        merged.slack_webhook = current.slack_webhook.clone();
    }
    // Generic webhook URL + headers: omitted (None) keeps the existing values.
    if merged.webhook_url.is_none() {
        merged.webhook_url = current.webhook_url.clone();
    }
    if merged.webhook_headers.is_none() {
        merged.webhook_headers = current.webhook_headers.clone();
    }
    // Email block: honor omitted=keep at block granularity.
    match merged.email.as_mut() {
        Some(new_email) => {
            // Email block present but smtp_pass omitted → keep the existing password.
            if new_email.smtp_pass.is_none() {
                new_email.smtp_pass = current.email.as_ref().and_then(|e| e.smtp_pass.clone());
            }
        }
        None => {
            // Omitted email block keeps the existing channel entirely (mirrors the
            // omitted=keep rule for secrets). Clearing a channel is not supported in v1.
            merged.email = current.email.clone();
        }
    }

    match spendwall_config::config_write::set_alerts(&s.config_path, &merged) {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Err(e) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_alerts", "detail": e.to_string() })))
                .into_response()
        }
    }
}

/// `GET /api/labels` — the exec-substring → label overrides from labels.toml.
/// Absent file ⇒ empty map. The map is returned under the `rows` key (mirrors
/// the other table endpoints; Task 3's UI consumes `rows`).
///
/// Tier 2 decision: labels are deliberately LEFT GLOBAL (NOT team-scoped). They
/// are display-name overrides for executable substrings — cosmetic metadata that
/// gates no access and reveals no spend, so they are not a confidentiality
/// boundary. Forcing a `team_id` onto display metadata would add complexity for
/// no security gain; label management stays member-or-admin at the global tier.
pub async fn get_labels(State(s): State<AppState>) -> Json<Value> {
    let map: std::collections::BTreeMap<String, String> = std::fs::read_to_string(&*s.labels_path)
        .ok()
        .and_then(|body| toml::from_str(&body).ok())
        .unwrap_or_default();
    Json(json!({ "rows": map }))
}

/// `PUT /api/labels` — replace labels.toml with the posted flat string map.
pub async fn put_labels(
    State(s): State<AppState>,
    user: Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>,
    Json(body): Json<Value>,
) -> Response {
    // Tier 2 §4: editing labels is member-or-admin (viewer blocked).
    if let Err(resp) = crate::authz::require_member_or_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    let map: std::collections::BTreeMap<String, String> = match serde_json::from_value(body) {
        Ok(m) => m,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_labels", "detail": e.to_string() })),
            )
                .into_response();
        }
    };
    match spendwall_config::config_write::set_labels(&s.labels_path, &map) {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Err(e) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_labels", "detail": e.to_string() })))
                .into_response()
        }
    }
}

/// `POST /api/alerts/test` — deliver a fixed "Spendwall test alert" through the
/// currently-configured channel (Slack preferred, else email). Returns
/// `{ ok, detail }`. If no channel is configured we return `200 { ok:false }`
/// (a missing channel is a normal "not set up yet" state, not a server error).
pub async fn post_test_alert(
    State(s): State<AppState>,
    user: Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>,
) -> Response {
    // Tier 2 §4: sending a test alert exercises admin-managed channels → admin-only.
    if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
        return resp;
    }
    let alerts =
        spendwall_config::Config::load_from_path(&s.config_path).map(|c| c.alerts).unwrap_or_default();

    // Pick a transport from the current config: Slack first, else email.
    let transport: Option<Box<dyn spendwall_alerts::Transport>> =
        if let Some(url) = alerts.slack_webhook.as_ref() {
            Some(Box::new(spendwall_alerts::SlackTransport::new(url.clone())))
        } else if let Some(email) = alerts.email.as_ref() {
            let cfg = spendwall_alerts::EmailConfig {
                from: email.from.clone(),
                to: email.to.clone(),
                smtp_host: email.smtp_host.clone(),
                smtp_port: email.smtp_port,
                smtp_user: email.smtp_user.clone(),
                smtp_pass: email.smtp_pass.clone(),
            };
            match spendwall_alerts::EmailTransport::new(cfg) {
                Ok(t) => Some(Box::new(t)),
                Err(e) => {
                    return (
                        StatusCode::OK,
                        Json(json!({ "ok": false, "detail": format!("invalid email config: {e}") })),
                    )
                        .into_response();
                }
            }
        } else {
            None
        };

    let Some(transport) = transport else {
        return (StatusCode::OK, Json(json!({ "ok": false, "detail": "no alert channel configured" })))
            .into_response();
    };

    // AlertKind has no dedicated "test" variant; reuse KillSwitchToggled with an
    // unmistakable payload. payload must carry `agent_id` + `message` strings.
    let alert = spendwall_alerts::Alert {
        ts: Utc::now(),
        kind: spendwall_alerts::AlertKind::KillSwitchToggled,
        severity: spendwall_alerts::Severity::Info,
        payload: json!({ "agent_id": "(test)", "message": "Spendwall test alert" }),
    };
    match transport.deliver(&alert).await {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true, "detail": "alert delivered" }))).into_response(),
        Err(e) => (StatusCode::OK, Json(json!({ "ok": false, "detail": e.to_string() }))).into_response(),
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
pub async fn post_kill_switch(
    State(s): State<AppState>,
    user: Option<axum::extract::Extension<crate::auth::ResolvedSessionUser>>,
    Json(body): Json<KillSwitchBody>,
) -> Response {
    if body.scope == "global" {
        // Tier 2 §4: the GLOBAL kill-switch is admin-only.
        if let Err(resp) = crate::authz::require_admin(user.as_ref().map(|e| &e.0)) {
            return resp;
        }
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
        // Tier 2 §4 / step 7: a member may stop only their OWN team's agents;
        // admin is unrestricted; viewer blocked. Resolve the agent's team from
        // agent_assignments; an unassigned (None) agent is admin-only.
        let agent_team = s.teams.agent_assignments().await.ok().and_then(|m| m.get(agent_str).copied());
        if let Err(resp) = crate::authz::require_team_manage(user.as_ref().map(|e| &e.0), agent_team) {
            return resp;
        }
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
