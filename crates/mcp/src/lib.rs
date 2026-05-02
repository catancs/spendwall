//! Spendwall MCP (Model Context Protocol) server. Exposes read-only tools to
//! agents that speak MCP — `get_remaining_budget`, `estimate_cost`. Talks to
//! the daemon over UDS using the same bearer-auth as the SDK.
//!
//! Module layout:
//! - `client`: SDK API client (real UDS + in-memory fake) used by the tool
//!   handlers and reused by the integration e2e.
//! - `tools`: pure tool-handler functions, decoupled from rmcp framing.
//! - `server`: rmcp `ServerHandler` impl that bridges `tools::*` onto the
//!   MCP `CallTool` / `ListTools` JSON-RPC surface and serves over stdio.

pub mod client;
pub mod server;
pub mod tools;

#[cfg(test)]
mod tools_tests;
