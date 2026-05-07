//! Spendwall SDK-facing HTTP API on a Unix domain socket (mode 0600, bearer-authed).
//!
//! Modules and re-exports are added incrementally by Phase 1 tasks. This file
//! starts empty so `cargo check` is green at the end of every Phase 0 task.

pub mod auth;
pub mod peer_capture;
pub mod routes;
pub mod uds;
pub mod webhooks_stripe;

pub use routes::build_router;
pub use uds::serve_uds;

#[cfg(test)]
mod auth_tests;
#[cfg(test)]
mod routes_tests;
#[cfg(test)]
mod uds_tests;
#[cfg(test)]
mod webhooks_stripe_tests;
