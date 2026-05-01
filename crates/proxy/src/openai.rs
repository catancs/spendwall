use crate::server::ProxyState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;

pub async fn handle_chat_completions(State(_s): State<ProxyState>) -> impl IntoResponse {
    (StatusCode::NOT_IMPLEMENTED, "implemented in task 19")
}
pub async fn handle_responses(State(_s): State<ProxyState>) -> impl IntoResponse {
    (StatusCode::NOT_IMPLEMENTED, "implemented in task 19")
}
pub async fn handle_completions(State(_s): State<ProxyState>) -> impl IntoResponse {
    (StatusCode::NOT_IMPLEMENTED, "implemented in task 19")
}
