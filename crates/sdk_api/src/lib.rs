//! Spendwall SDK-facing HTTP API on a Unix domain socket (mode 0600, bearer-authed).
//!
//! Modules and re-exports are added incrementally by Phase 1 tasks. This file
//! starts empty so `cargo check` is green at the end of every Phase 0 task.

pub mod peer_capture;
pub mod routes;
pub mod uds;
pub mod webhooks_stripe;

pub use routes::build_router;
pub use uds::serve_uds;

#[cfg(test)]
mod routes_tests;
// UDS-only: every test binds a Unix-domain socket via `hyperlocal` (a
// Unix-only client) and asserts 0600 socket perms — meaningless on Windows,
// where the SDK transport is a named pipe. Gate the whole module off Windows.
#[cfg(all(test, unix))]
mod uds_tests;
#[cfg(test)]
mod webhooks_stripe_tests;
