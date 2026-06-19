//! `Transport` trait + `TransportError` — typed bridge between the
//! dispatcher's retry loop and the per-channel implementations
//! (Slack, email, …).
//!
//! Errors split into two arms so the dispatcher can decide whether to
//! retry: `Retryable` for transient network/5xx/429 conditions,
//! `Permanent` for misconfiguration / 4xx that won't recover by retry.

use crate::alert::Alert;
use async_trait::async_trait;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("retryable transport error: {0}")]
    Retryable(String),
    #[error("permanent transport error: {0}")]
    Permanent(String),
}

#[async_trait]
pub trait Transport: Send + Sync {
    /// Logical name of this transport, used in DLQ rows for triage.
    fn name(&self) -> &'static str;
    async fn deliver(&self, alert: &Alert) -> Result<(), TransportError>;
}

pub mod email;
mod slack;
mod webhook;

pub use email::{EmailConfigError, EmailTransport};
pub use slack::SlackTransport;
pub use webhook::WebhookTransport;
