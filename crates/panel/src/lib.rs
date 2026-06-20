pub mod anomalies;
pub mod approvals;
pub mod assets;
pub mod auth;
pub mod authz;
pub mod bootstrap;
pub mod client_context;
pub mod login;
pub mod loopback;
pub mod oidc;
pub mod routes;
pub mod server;
pub mod state;
pub mod teams_routes;
pub mod users_routes;
pub mod ws;

pub use auth::CsrfStore;
pub use bootstrap::BootstrapToken;
pub use client_context::ClientContext;
pub use server::build_router;
pub use spendwall_policy::kill_switch::KillSwitchMap;
pub use state::AppState;
pub use ws::{PanelEvent, PanelEventSender};

#[cfg(test)]
mod approvals_tests;
#[cfg(test)]
mod assets_tests;
#[cfg(test)]
mod auth_tests;
#[cfg(test)]
mod login_tests;
#[cfg(test)]
mod loopback_tests;
#[cfg(test)]
mod oidc_tests;
#[cfg(test)]
mod routes_tests;
#[cfg(test)]
mod server_tests;
#[cfg(test)]
mod session_mw_tests;
#[cfg(test)]
mod state_tests;
#[cfg(test)]
mod ws_tests;
