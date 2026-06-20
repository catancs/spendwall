use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use spendwall_core::CapId;

#[derive(Debug, Serialize)]
pub struct BlockedBody {
    pub error: BlockedDetail,
}

#[derive(Debug, Serialize)]
pub struct BlockedDetail {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub cap_id: String,
    pub projected_cents: i64,
    pub limit_cents: i64,
    pub appeal_url: String,
    pub message: String,
}

pub fn blocked_402(
    cap_id: CapId,
    projected_cents: i64,
    limit_cents: i64,
    appeal_url: String,
) -> impl IntoResponse {
    let cap_str = cap_id.to_string();
    let body = BlockedBody {
        error: BlockedDetail {
            kind: "spendwall_blocked",
            cap_id: cap_str.clone(),
            projected_cents,
            limit_cents,
            appeal_url,
            message: format!(
                "Cap '{cap_str}' would be exceeded: projected {projected_cents}c > limit {limit_cents}c"
            ),
        },
    };
    (StatusCode::PAYMENT_REQUIRED, Json(body))
}

/// 503 returned when a gateway rule matched but every failover target was
/// unavailable (circuit-open or exhausted after retries). Mirrors the
/// content-free, structured-error shape of `blocked_402`. The body is
/// deliberately generic ("all upstreams unavailable") — it carries no member
/// base URLs or header-override secrets, consistent with §11's "header-override
/// secrets never logged" and the content-free audit contract.
pub fn service_unavailable_503() -> impl IntoResponse {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({
            "error": {
                "type": "all_upstreams_unavailable",
                "message": "All gateway upstreams for this request are unavailable"
            }
        })),
    )
}

/// Structured body for a rate-limited (429) response. Mirrors [`BlockedBody`]'s
/// `{ "error": { ... } }` envelope so clients parse one shape for both refusals,
/// distinguished by `code`/`type`.
#[derive(Debug, Serialize)]
pub struct RateLimitedBody {
    pub error: RateLimitedDetail,
}

#[derive(Debug, Serialize)]
pub struct RateLimitedDetail {
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// Machine-readable code, parallel to a cap block's structured shape.
    pub code: &'static str,
    /// The id of the `[[ratelimit]]` rule that tripped.
    pub ratelimit_id: String,
    /// Which limit tripped: `"requests"` or `"tokens"`.
    pub which: &'static str,
    /// Best-effort seconds until the client may retry (also set as the
    /// `Retry-After` header).
    pub retry_after_secs: u64,
    pub message: String,
}

/// 429 Too Many Requests for a rate-limit breach. Sets a `Retry-After` header
/// (whole seconds) alongside the structured body so both HTTP-aware clients and
/// JSON parsers can react.
pub fn rate_limited_429(ratelimit_id: String, which: &'static str, retry_after_secs: u64) -> Response {
    let body = RateLimitedBody {
        error: RateLimitedDetail {
            kind: "spendwall_rate_limited",
            code: "rate_limited",
            ratelimit_id: ratelimit_id.clone(),
            which,
            retry_after_secs,
            message: format!(
                "Rate limit '{ratelimit_id}' exceeded ({which}); retry after {retry_after_secs}s"
            ),
        },
    };
    let mut resp = (StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response();
    if let Ok(v) = axum::http::HeaderValue::from_str(&retry_after_secs.to_string()) {
        resp.headers_mut().insert(axum::http::header::RETRY_AFTER, v);
    }
    resp
}
