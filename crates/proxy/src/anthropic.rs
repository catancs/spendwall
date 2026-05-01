use crate::server::ProxyState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;

pub async fn handle_messages(State(_s): State<ProxyState>) -> impl IntoResponse {
    (StatusCode::NOT_IMPLEMENTED, "implemented in task 18")
}
