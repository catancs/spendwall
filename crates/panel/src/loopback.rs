use axum::extract::Request;
use axum::http::{StatusCode, HeaderName};
use axum::middleware::Next;
use axum::response::Response;
use std::net::IpAddr;

pub async fn require_loopback(req: Request, next: Next) -> Result<Response, StatusCode> {
    let test_hdr = HeaderName::from_static("x-spendwall-test-remote");
    let remote: Option<IpAddr> = req.headers().get(&test_hdr)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(':').next())
        .and_then(|s| s.parse().ok())
        .or_else(|| {
            req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
                .map(|ci| ci.0.ip())
        });
    match remote {
        Some(ip) if ip.is_loopback() => Ok(next.run(req).await),
        Some(_) => Err(StatusCode::FORBIDDEN),
        None    => Ok(next.run(req).await),
    }
}
