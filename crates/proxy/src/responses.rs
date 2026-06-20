use axum::http::StatusCode;
use axum::response::IntoResponse;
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
