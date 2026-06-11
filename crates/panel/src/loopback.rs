//! Panel access guard. Allows a request when the transport peer is loopback or
//! a trusted proxy, and independently refuses to serve Open (no-auth) mode to
//! any non-loopback client — defense in depth, even via a trusted proxy.
//!
//! Reads the `ClientContext` inserted by `client_context::client_context`,
//! which MUST be layered outermost (see `server::build_router`).

use crate::client_context::ClientContext;
use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use spendwall_auth::AuthState;

pub async fn require_access(
    State(st): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let ctx = *req.extensions().get::<ClientContext>().ok_or(StatusCode::INTERNAL_SERVER_ERROR)?; // middleware must run first

    // Direct non-loopback connection that bypassed the proxy → refuse.
    if !ctx.peer_allowed {
        return Err(StatusCode::FORBIDDEN);
    }

    // Defense in depth: never serve no-auth (Open) mode to a non-loopback
    // client, even one arriving via a trusted proxy.
    if !ctx.ip.is_loopback() && crate::login::current_auth_state(&st).await == AuthState::Open {
        return Err(StatusCode::FORBIDDEN);
    }

    Ok(next.run(req).await)
}
