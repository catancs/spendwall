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
