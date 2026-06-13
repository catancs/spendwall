//! Panel route: recent spend-anomaly detections (read-only list).

use crate::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

pub async fn get_anomalies(State(s): State<AppState>) -> Response {
    match s.audit.list_recent_detections(50).await {
        Ok(rows) => Json(rows).into_response(),
        Err(e) => {
            tracing::error!("list_recent_detections: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "audit error").into_response()
        }
    }
}
