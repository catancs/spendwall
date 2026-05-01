use crate::anthropic::serve;
use crate::server::ProxyState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;

pub async fn handle_chat_completions(
    State(s): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    serve(&s, "openai", headers, body, "/v1/chat/completions").await
}

pub async fn handle_responses(
    State(s): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    serve(&s, "openai", headers, body, "/v1/responses").await
}

pub async fn handle_completions(
    State(s): State<ProxyState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    serve(&s, "openai", headers, body, "/v1/completions").await
}
