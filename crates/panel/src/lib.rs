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

#[cfg(test)] mod server_tests;
#[cfg(test)] mod loopback_tests;
