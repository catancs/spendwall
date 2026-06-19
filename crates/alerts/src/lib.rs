//! Spendwall alerts crate — typed transports for cap-violation alerts and
//! related notifications. Replaces Plan-2's inline `proxy::alerts` module.
//!
//! Public surface (filled in across phases A1+A2):
//!   - `Transport` trait: `async fn deliver(&self, alert: &Alert) -> Result<()>`
//!   - `SlackTransport`, `EmailTransport`: built-in implementations
//!   - `AlertDispatcher`: retry-with-backoff + dead-letter queue
//!   - `Alert`: typed envelope (kind, severity, payload, retry hints)
//!
//! Reliability model: best-effort with persisted DLQ. A transport failure
//! retries up to N times with exponential backoff, then commits to the
//! dead-letter table (`alert_deadletter` rows) for human triage.

pub mod alert;
pub mod dispatcher;
pub mod transport;

#[cfg(test)]
mod dispatcher_tests;
#[cfg(test)]
mod transport_tests;

pub use alert::{Alert, AlertKind, Severity};
pub use dispatcher::{AlertDispatcher, DispatcherConfig};
pub use transport::email::EmailConfig;
pub use transport::{
    EmailConfigError, EmailTransport, SlackTransport, Transport, TransportError, WebhookTransport,
};
