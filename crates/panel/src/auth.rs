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
        "/api/auth/check" | "/api/auth/setup" | "/api/auth/login" | "/api/auth/logout" | "/api/health"
    ) || !path.starts_with("/api/") // static SPA assets + fallback
}

/// The authenticated user behind the validated session cookie, inserted
/// into request extensions by `require_session` so handlers can attribute
/// actions (e.g. who granted an approval). Absent in open/no-users mode.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedSessionUser {
    pub user_id: i64,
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
                let mut req = req;
                req.extensions_mut().insert(ResolvedSessionUser { user_id: session.user_id });
                Ok(next.run(req).await)
            }
            _ => Err(StatusCode::UNAUTHORIZED),
        },
        None => Err(StatusCode::UNAUTHORIZED),
    }
}
