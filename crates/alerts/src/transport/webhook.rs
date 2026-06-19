//! Generic HTTP-webhook transport.
//!
//! POSTs the `Alert` as a JSON body to an operator-configured URL, so alerts
//! can reach arbitrary sinks (PagerDuty Events API, Discord, n8n, generic HTTP
//! receivers, …). Unlike `SlackTransport` (which renders a Slack-specific
//! `attachments` shape) this serializes the raw `Alert` envelope verbatim so the
//! receiver gets the full typed payload (`ts`, `kind`, `severity`, `payload`).
//!
//! Optional static headers (e.g. `Authorization`, `X-Routing-Key`) are attached
//! to every request, letting an operator authenticate to the sink without a
//! bespoke transport.
//!
//! Response mapping mirrors Slack:
//!   * 2xx → `Ok(())`
//!   * 5xx, 429, 408 → `TransportError::Retryable` (let the dispatcher retry)
//!   * other 4xx → `TransportError::Permanent` (e.g. bad URL / auth)
//!   * network error → `Retryable` (timeout / DNS / connect)

use crate::alert::Alert;
use crate::transport::{Transport, TransportError};
use async_trait::async_trait;
use std::collections::HashMap;
use std::time::Duration;

pub struct WebhookTransport {
    url: String,
    headers: HashMap<String, String>,
    client: reqwest::Client,
}

impl WebhookTransport {
    /// Construct a webhook transport posting to `url` with optional static
    /// headers attached to every request. Mirrors `SlackTransport::new`'s
    /// 10-second-timeout client.
    pub fn new(url: impl Into<String>, headers: HashMap<String, String>) -> Self {
        let client =
            reqwest::Client::builder().timeout(Duration::from_secs(10)).build().expect("reqwest client");
        Self { url: url.into(), headers, client }
    }
}

#[async_trait]
impl Transport for WebhookTransport {
    fn name(&self) -> &'static str {
        "webhook"
    }

    async fn deliver(&self, alert: &Alert) -> Result<(), TransportError> {
        // Serialize the full typed Alert envelope as the JSON body. Receivers
        // (Discord/n8n/PagerDuty/…) get ts/kind/severity/payload verbatim.
        let mut req = self.client.post(&self.url).json(alert);
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| TransportError::Retryable(format!("webhook send: {e}")))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let body = resp.text().await.unwrap_or_default();
        if status.as_u16() >= 500 || status.as_u16() == 429 || status.as_u16() == 408 {
            return Err(TransportError::Retryable(format!("webhook {status} {body}")));
        }
        Err(TransportError::Permanent(format!("webhook {status} {body}")))
    }
}
