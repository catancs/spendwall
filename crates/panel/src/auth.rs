use axum::extract::{Request, State};
use axum::http::{HeaderName, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use parking_lot::RwLock;
use rand::RngCore;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct CsrfStore {
    issued: RwLock<HashMap<String, Instant>>,
    ttl: Duration,
}

impl CsrfStore {
    pub fn new(ttl_secs: u64) -> Self {
        Self { issued: RwLock::new(HashMap::new()), ttl: Duration::from_secs(ttl_secs) }
    }
    pub fn issue(&self) -> String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let mut buf = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut buf);
        let token = URL_SAFE_NO_PAD.encode(buf);
        self.issued.write().insert(token.clone(), Instant::now());
        token
    }
    pub fn verify(&self, token: &str) -> bool {
        let mut g = self.issued.write();
        let now = Instant::now();
        g.retain(|_, ts| now.duration_since(*ts) < self.ttl);
        g.contains_key(token)
    }
}

pub async fn require_csrf(req: Request, next: Next) -> Result<Response, StatusCode> {
    let method = req.method().clone();
    if matches!(method, axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS) {
        return Ok(next.run(req).await);
    }
    let token = req
        .headers()
        .get(HeaderName::from_static("x-csrf-token"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let store = req.extensions().get::<Arc<CsrfStore>>().cloned();
    match (token, store) {
        (Some(t), Some(s)) if s.verify(&t) => Ok(next.run(req).await),
        _ => Err(StatusCode::FORBIDDEN),
    }
}

/// Paths reachable without a session (avoids bootstrap lockout, spec §4.4).
///
/// `/api/auth/logout` is exempt so a user whose session has already expired
/// can still clear their cookie. Logout is a no-op if no session is present —
/// it simply clears the cookie — so exempting it is safe.
fn is_exempt(path: &str) -> bool {
    matches!(
        path,
        "/api/auth/check"
            | "/api/auth/setup"
            | "/api/auth/login"
            | "/api/auth/logout"
            // OIDC login + callback ARE the authentication path — they cannot
            // require a session or no one could ever log in via SSO.
            | "/api/auth/oidc/login"
            | "/api/auth/oidc/callback"
            | "/api/health"
    ) || !path.starts_with("/api/") // static SPA assets + fallback
}

/// The authenticated user behind the validated session cookie, inserted
/// into request extensions by `require_session` so handlers can attribute
/// actions (e.g. who granted an approval) and authorize them (Tier 2 RBAC).
/// Absent in open/no-users mode.
///
/// **Frozen interface (Tier 2 §9).** Phases 2A (teams) and 2B (SSO) build
/// against this exact shape:
/// - `role` — the caller's global RBAC role, resolved from `UserStore` per
///   request, so a role change takes effect on the next request.
/// - `team_ids` — the caller's team memberships. Empty in Phase 1; Phase 2A
///   populates it from `team_members` (the table does not exist yet).
///
/// No longer `Copy` (`team_ids` owns a `Vec`); it is still cheap `Clone`.
#[derive(Debug, Clone)]
pub struct ResolvedSessionUser {
    pub user_id: i64,
    pub role: spendwall_auth::Role,
    pub team_ids: Vec<i64>,
}

/// In `login` state, require a valid session for all non-exempt `/api/*` routes.
pub async fn require_session(
    State(st): State<crate::state::AppState>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let path = req.uri().path().to_string();
    if is_exempt(&path) {
        return Ok(next.run(req).await);
    }
    // Only enforce when users exist (i.e. login state). Open/setup => pass.
    if st.users.count().await.unwrap_or(0) == 0 {
        return Ok(next.run(req).await);
    }
    match crate::login::session_id_from_cookies(req.headers(), &st.session_secret) {
        Some(id) => match st.sessions.validate(&id).await {
            Ok(Some(session)) => {
                // Resolve the session's user_id into its current role so authz
                // checks read fresh role state on every request (a role change
                // takes effect on the next call, not just the next login). A
                // session whose user has since been deleted fails closed → 401.
                let role = match st.users.find_by_id(session.user_id).await {
                    Ok(Some(u)) => u.role,
                    Ok(None) => return Err(StatusCode::UNAUTHORIZED),
                    Err(_) => return Err(StatusCode::UNAUTHORIZED),
                };
                // Tier 2 Phase 2A: resolve the caller's team memberships per
                // request so a membership change takes effect on the next call
                // (same freshness contract as `role`). A query failure fails
                // closed to an empty set: a non-admin then sees nothing (the
                // `spend_scope` empty-team case), never another team's data.
                let team_ids = st.teams.team_ids_for(session.user_id).await.unwrap_or_default();
                let mut req = req;
                req.extensions_mut().insert(ResolvedSessionUser {
                    user_id: session.user_id,
                    role,
                    team_ids,
                });
                Ok(next.run(req).await)
            }
            _ => Err(StatusCode::UNAUTHORIZED),
        },
        None => Err(StatusCode::UNAUTHORIZED),
    }
}
