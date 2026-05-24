//! Panel auth HTTP: setup wizard, login, logout, and the tri-state check.

use crate::state::AppState;
use axum::{
    extract::{ConnectInfo, Extension, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use spendwall_auth::AuthState;
use std::net::{IpAddr, SocketAddr};

pub const SESSION_COOKIE: &str = "spendwall_session";

/// Is the panel bound to a loopback address? Derived from config bind string.
fn bound_loopback(st: &AppState) -> bool {
    let cfg = st.config.load();
    cfg.listeners
        .panel
        .bind
        .parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false) // unparsable/"0.0.0.0" => treat as exposed
}

/// Resolve the current auth state (queries user count).
pub async fn current_auth_state(st: &AppState) -> AuthState {
    let count = st.users.count().await.unwrap_or(0);
    let mode = st.config.load().listeners.panel.auth_mode;
    spendwall_auth::resolve(mode, bound_loopback(st), count)
}

pub async fn auth_check(State(st): State<AppState>) -> Json<serde_json::Value> {
    let state = current_auth_state(&st).await;
    let token = st.csrf.issue();
    Json(json!({ "mode": state.as_str(), "user": serde_json::Value::Null, "csrf_token": token }))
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
        format!(
            "{SESSION_COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{secure}"
        ),
    )
}

fn is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.eq_ignore_ascii_case("https"))
        .unwrap_or(false)
}

/// Resolve the client IP for rate-limiting.
///
/// Priority:
///   1. Real peer IP from `ConnectInfo<SocketAddr>` (always present in production
///      because the daemon binds with `into_make_service_with_connect_info`).
///   2. `x-spendwall-test-remote` header — honored only when ConnectInfo is absent
///      (oneshot/unit tests that don't supply connect-info). This header is **not**
///      consulted in production, so it cannot be used to spoof the rate-limiter key.
///   3. `127.0.0.1` as a final safety fallback.
fn client_ip(
    connect_info: Option<&Extension<ConnectInfo<SocketAddr>>>,
    headers: &HeaderMap,
) -> IpAddr {
    // 1. Real peer IP — non-spoofable, always wins when present.
    if let Some(Extension(ci)) = connect_info {
        return ci.0.ip();
    }
    // 2. Test header — only reached in unit/oneshot tests without ConnectInfo.
    if let Some(ip) = headers
        .get("x-spendwall-test-remote")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(':').next())
        .and_then(|s| s.parse().ok())
    {
        return ip;
    }
    // 3. Final fallback.
    IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
}

/// POST /api/auth/setup — create the first admin. Allowed only in setup/open.
pub async fn setup(
    State(st): State<AppState>,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(creds): Json<Credentials>,
) -> Response {
    let ip = client_ip(connect_info.as_ref(), &headers);
    if !st.rate_limiter.check(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many attempts").into_response();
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
    let user = match st.users.create(&creds.username, &creds.password).await {
        Ok(u) => u,
        Err(e) => {
            tracing::error!("setup create: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "create failed").into_response();
        }
    };
    issue_session_response(&st, user.id, is_https(&headers), StatusCode::OK).await
}

/// POST /api/auth/login
pub async fn login(
    State(st): State<AppState>,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(creds): Json<Credentials>,
) -> Response {
    let ip = client_ip(connect_info.as_ref(), &headers);
    if !st.rate_limiter.check(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many attempts").into_response();
    }
    match st.users.verify_login(&creds.username, &creds.password).await {
        Ok(Some(user)) => {
            // Successful login — do NOT record a failure.
            issue_session_response(&st, user.id, is_https(&headers), StatusCode::OK).await
        }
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

async fn issue_session_response(
    st: &AppState,
    user_id: i64,
    https: bool,
    ok: StatusCode,
) -> Response {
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
