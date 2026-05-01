//! Spendwall SDK-facing HTTP API on a Unix domain socket (mode 0600, bearer-authed).
//!
//! Modules and re-exports are added incrementally by Phase 1 tasks. This file
//! starts empty so `cargo check` is green at the end of every Phase 0 task.

pub mod auth;
pub mod routes;

pub use routes::build_router;

#[cfg(test)]
mod auth_tests;
#[cfg(test)]
mod routes_tests;
