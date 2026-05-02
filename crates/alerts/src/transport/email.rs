//! Email transport via `lettre` over STARTTLS.
//!
//! Renders a plaintext subject/body from the typed `Alert` and submits via
//! an authenticated SMTP relay. Empty `to` is rejected at construction
//! (`EmailConfigError::NoRecipients`); network/STARTTLS errors map to
//! `Retryable`; malformed addresses encountered at send time map to `Permanent`.
//!
//! Note: full SMTP delivery is integration-level and out of unit scope —
//! the unit suite exercises the rendering path via `render_for_test`.

use crate::alert::Alert;
use crate::transport::{Transport, TransportError};
use async_trait::async_trait;
use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EmailConfig {
    pub from: String,
    pub to: Vec<String>,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_user: Option<String>,
    pub smtp_pass: Option<String>,
}

/// Errors returned from `EmailTransport::new` when the static config is
/// invalid. These are caught at boot, not on first deliver, so an
/// operator notices misconfiguration before any alerts are dropped.
#[derive(Debug, Error)]
pub enum EmailConfigError {
    #[error("email transport requires at least one recipient")]
    NoRecipients,
}

#[derive(Debug)]
pub struct EmailTransport {
    cfg: EmailConfig,
}

#[derive(Debug)]
pub struct RenderedEmail {
    pub subject: String,
    pub body: String,
}

impl EmailTransport {
    pub fn new(cfg: EmailConfig) -> Result<Self, EmailConfigError> {
        if cfg.to.is_empty() {
            return Err(EmailConfigError::NoRecipients);
        }
        Ok(Self { cfg })
    }

    pub fn render_for_test(&self, alert: &Alert) -> RenderedEmail {
        let subject = format!("[Spendwall:{}] {}", alert.severity, alert.kind);
        let mut body = String::new();
        body.push_str(&format!("ts: {}\n", alert.ts.to_rfc3339()));
        body.push_str(&format!("kind: {}\n", alert.kind));
        body.push_str(&format!("severity: {}\n", alert.severity));
        if let Some(a) = alert.agent_id() {
            body.push_str(&format!("agent_id: {a}\n"));
        }
        if let Some(m) = alert.message() {
            body.push_str(&format!("message: {m}\n"));
        }
        body.push_str(&format!(
            "payload: {}\n",
            serde_json::to_string_pretty(&alert.payload).unwrap_or_default()
        ));
        RenderedEmail { subject, body }
    }
}

#[async_trait]
impl Transport for EmailTransport {
    fn name(&self) -> &'static str {
        "email"
    }

    async fn deliver(&self, alert: &Alert) -> Result<(), TransportError> {
        let RenderedEmail { subject, body } = self.render_for_test(alert);

        // Invariant: `EmailTransport::new` rejects empty `cfg.to`, so this
        // iterator is guaranteed non-empty.
        let mut builder = Message::builder()
            .from(self.cfg.from.parse().map_err(|e| TransportError::Permanent(format!("from: {e}")))?);
        for rcpt in &self.cfg.to {
            builder = builder.to(rcpt.parse().map_err(|e| TransportError::Permanent(format!("to: {e}")))?);
        }
        let email = builder
            .subject(subject)
            .header(ContentType::TEXT_PLAIN)
            .body(body)
            .map_err(|e| TransportError::Permanent(format!("build: {e}")))?;

        let mut tx_builder = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&self.cfg.smtp_host)
            .map_err(|e| TransportError::Retryable(format!("smtp setup: {e}")))?
            .port(self.cfg.smtp_port);
        if let (Some(u), Some(p)) = (self.cfg.smtp_user.as_ref(), self.cfg.smtp_pass.as_ref()) {
            tx_builder = tx_builder.credentials(Credentials::new(u.clone(), p.clone()));
        }
        let mailer = tx_builder.build();
        mailer.send(email).await.map_err(|e| TransportError::Retryable(format!("smtp send: {e}")))?;
        Ok(())
    }
}
