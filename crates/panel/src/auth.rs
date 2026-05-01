use axum::extract::Request;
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
