//! Multi-user auth: user store, sessions, password hashing, rate limiting,
//! and tri-state auth resolution. Data + security logic only — the HTTP
//! layer lives in `spendwall-panel`, the CLI/UDS layer in `spendwall-sdk-api`.

pub mod password;
pub mod state;

pub use state::{resolve, AuthState};
