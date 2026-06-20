//! Multi-user auth: user store, sessions, password hashing, rate limiting,
//! and tri-state auth resolution. Data + security logic only — the HTTP
//! layer lives in `spendwall-panel`, the CLI/UDS layer in `spendwall-sdk-api`.

pub mod cookie;
pub mod keys;
pub mod keys_write;
pub mod password;
pub mod ratelimit;
pub mod sessions;
pub mod state;
pub mod teams;
pub mod users;

pub use keys::{generate_token, new_handle, KeyBudget, KeyHandle, KeyRecord, KeyStore, KeyStoreError};
pub use keys_write::{revoke_key, upsert_key, KeyWriteError};
pub use sessions::{Session, SessionInfo, SessionStore};
pub use state::{resolve, AuthState};
pub use teams::{Team, TeamCreateError, TeamStore};
pub use users::{CreateError, DeleteOutcome, Role, User, UserStore};
