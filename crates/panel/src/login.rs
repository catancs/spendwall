//! Panel auth HTTP: setup wizard, login, logout, and the tri-state check.

use crate::client_context::ClientContext;
use crate::state::AppState;
use axum::{
    extract::{Extension, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use spendwall_auth::AuthState;
use std::net::IpAddr;

pub const SESSION_COOKIE: &str = "spendwall_session";

/// Is the panel bound to a loopback address? Derived from config bind string.
fn bound_loopback(st: &AppState) -> bool {
    let cfg = st.config.load();
    cfg.listeners.panel.bind.parse::<IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false)
    // unparsable/"0.0.0.0" => treat as exposed
}

/// Resolve the current auth state (queries user count).
pub async fn current_auth_state(st: &AppState) -> AuthState {
    let count = st.users.count().await.unwrap_or(0);
    let mode = st.config.load().listeners.panel.auth_mode;
    spendwall_auth::resolve(mode, bound_loopback(st), count)
}

pub async fn auth_check(State(st): State<AppState>, headers: HeaderMap) -> Json<serde_json::Value> {
    let state = current_auth_state(&st).await;
    let token = st.csrf.issue();
    // Expose the current session user's global role so the SPA can role-gate
    // control-plane actions (Tier 2 §8 — defense in depth only; the server is
    // the real gate). `null` when there is no session (Open mode / not logged
    // in); the UI treats an absent role as "Open-mode admin" to preserve the
    // pre-RBAC single-user experience.
    let role = current_session_role(&st, &headers).await.map(|r| r.as_str());
    // Expose whether SSO is configured so the login screen can render a
    // "Sign in with SSO" button (Tier 2 §7/§8). Defense-in-depth / UX only —
    // the OIDC routes themselves refuse to start a flow when disabled.
    let sso_enabled = st.config.load().auth.oidc.enabled;
    Json(json!({
        "mode": state.as_str(),
        "user": serde_json::Value::Null,
        "role": role,
        "sso_enabled": sso_enabled,
        "csrf_token": token,
    }))
}

/// Resolve the role of the user behind the request's session cookie, if any.
/// Mirrors `require_session`'s resolution but returns `None` (rather than 401)
/// when unauthenticated — `auth_check` is reachable without a session.
async fn current_session_role(
    st: &AppState,
    headers: &HeaderMap,
) -> Option<spendwall_auth::Role> {
    let id = session_id_from_cookies(headers, &st.session_secret)?;
    let session = st.sessions.validate(&id).await.ok().flatten()?;
    let user = st.users.find_by_id(session.user_id).await.ok().flatten()?;
    Some(user.role)
}

#[derive(Deserialize)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

fn set_cookie_header(value: String, https: bool, max_age: i64) -> (header::HeaderName, String) {
    let secure = if https { "; Secure" } else { "" };
    (
        header::SET_COOKIE,
        format!("{SESSION_COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{secure}"),
    )
}

pub async fn setup(
    State(st): State<AppState>,
    Extension(ctx): Extension<ClientContext>,
    headers: HeaderMap,
    Json(creds): Json<Credentials>,
) -> Response {
    let ip = ctx.ip;
    if !st.rate_limiter.check(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many attempts").into_response();
    }
    // Bootstrap-token gate: required only when the request did not originate
    // from a loopback client (preserves the local single-user setup flow).
    if !ip.is_loopback() {
        let presented = headers.get("x-bootstrap-token").and_then(|v| v.to_str().ok());
        if !st.bootstrap.verify(presented) {
            st.rate_limiter.record_failure(ip);
            return (StatusCode::FORBIDDEN, "invalid or missing bootstrap token").into_response();
        }
    }
    if st.users.count().await.unwrap_or(0) > 0 {
        st.rate_limiter.record_failure(ip);
        return (StatusCode::CONFLICT, "already initialized").into_response();
    }
    let min = st.config.load().auth.min_password_len;
    if creds.password.chars().count() < min {
        st.rate_limiter.record_failure(ip);
        return (StatusCode::BAD_REQUEST, format!("password must be >= {min} chars")).into_response();
    }
    // The first user created via the setup wizard is the bootstrap admin (Tier 2
    // §4: the M2 "everyone is admin" posture maps to an explicit `admin` here).
    let user = match st.users.create(&creds.username, &creds.password, spendwall_auth::Role::Admin).await {
        Ok(u) => u,
        Err(e) => {
            tracing::error!("setup create: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "create failed").into_response();
        }
    };
    // First admin now exists — burn the one-time bootstrap token.
    st.bootstrap.consume();
    issue_session_response(&st, user.id, ctx.is_https, StatusCode::OK).await
}

/// POST /api/auth/login
pub async fn login(
    State(st): State<AppState>,
    Extension(ctx): Extension<ClientContext>,
    Json(creds): Json<Credentials>,
) -> Response {
    let ip = ctx.ip;
    if !st.rate_limiter.check(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many attempts").into_response();
    }
    match st.users.verify_login(&creds.username, &creds.password).await {
        Ok(Some(user)) => issue_session_response(&st, user.id, ctx.is_https, StatusCode::OK).await,
        Ok(None) => {
            st.rate_limiter.record_failure(ip);
            (StatusCode::UNAUTHORIZED, "invalid credentials").into_response()
        }
        Err(e) => {
            tracing::error!("login verify: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "login failed").into_response()
        }
    }
}

async fn issue_session_response(st: &AppState, user_id: i64, https: bool, ok: StatusCode) -> Response {
    let ttl = st.config.load().auth.session_ttl_secs;
    let sess = match st.sessions.create(user_id).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("session create: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "session failed").into_response();
        }
    };
    let cookie = spendwall_auth::cookie::sign(&sess.id, &st.session_secret);
    let (name, val) = set_cookie_header(cookie, https, ttl);
    (ok, [(name, val)], Json(json!({ "ok": true }))).into_response()
}

/// POST /api/auth/logout
pub async fn logout(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(id) = session_id_from_cookies(&headers, &st.session_secret) {
        let _ = st.sessions.delete(&id).await;
    }
    let (name, val) = set_cookie_header(String::new(), false, 0);
    (StatusCode::OK, [(name, val)], Json(json!({ "ok": true }))).into_response()
}

/// Extract + verify the session id from the Cookie header.
pub fn session_id_from_cookies(headers: &HeaderMap, secret: &[u8]) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix(&format!("{SESSION_COOKIE}=")) {
            return spendwall_auth::cookie::verify(v, secret);
        }
    }
    None
}
