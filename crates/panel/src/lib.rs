pub mod server;
pub mod state;
pub mod auth;
pub mod loopback;
pub mod ws;
pub mod routes;
pub mod assets;

pub use server::build_router;
pub use state::AppState;
pub use ws::{PanelEvent, PanelEventSender};
pub use auth::CsrfStore;

#[cfg(test)] mod server_tests;
#[cfg(test)] mod loopback_tests;
#[cfg(test)] mod auth_tests;
#[cfg(test)] mod routes_tests;
#[cfg(test)] mod ws_tests;
#[cfg(test)] mod assets_tests;
