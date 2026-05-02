//! Spendwall MCP (Model Context Protocol) server. Exposes read-only tools to
//! agents that speak MCP — `get_remaining_budget`, `estimate_cost`. Talks to
//! the daemon over UDS using the same bearer-auth as the SDK.
//!
//! Modules added incrementally by Phase 7 tasks. Same `pub mod` convention
//! as Plan-2 crates: each task that creates a new file under this directory
//! must append the matching `pub mod` declaration to this lib.rs.
