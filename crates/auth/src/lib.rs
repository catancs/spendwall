//! Multi-user auth: user store, sessions, password hashing, rate limiting,
//! and tri-state auth resolution. Data + security logic only — the HTTP
//! layer lives in `spendwall-panel`, the CLI/UDS layer in `spendwall-sdk-api`.

pub mod password;
pub mod state;
pub mod users;

pub use state::{resolve, AuthState};
pub use users::{User, UserStore};
