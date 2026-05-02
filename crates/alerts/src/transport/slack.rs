//! Slack incoming-webhook transport.
//!
//! Posts a JSON `attachments`-shaped payload to a Slack webhook URL.
//! Maps responses:
//!   * 2xx → `Ok(())`
//!   * 5xx, 429 → `TransportError::Retryable` (let the dispatcher retry)
//!   * other 4xx → `TransportError::Permanent` (e.g. revoked webhook)
//!   * network error → `Retryable` (timeout / DNS / connect)

use crate::alert::{Alert, Severity};
use crate::transport::{Transport, TransportError};
use async_trait::async_trait;
use serde_json::json;
use std::time::Duration;

pub struct SlackTransport {
    webhook_url: String,
    client: reqwest::Client,
}

impl SlackTransport {
    pub fn new(webhook_url: impl Into<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("reqwest client");
        Self {
            webhook_url: webhook_url.into(),
            client,
        }
    }

    fn render_payload(alert: &Alert) -> serde_json::Value {
        let color = match alert.severity {
            Severity::Info => "#2eb886",
            Severity::Warning => "#daa038",
            Severity::Critical => "#d11212",
        };
        let title = format!("Spendwall — {:?}", alert.kind);
        let text = alert.message().unwrap_or("(no message)");
        let agent = alert.agent_id().unwrap_or("?");
        json!({
            "attachments": [{
                "color": color,
                "title": title,
                "text": text,
                "fields": [{ "title": "agent", "value": agent, "short": true }],
                "ts": alert.ts.timestamp(),
            }]
        })
    }
}

#[async_trait]
impl Transport for SlackTransport {
    fn name(&self) -> &'static str {
        "slack"
    }

    async fn deliver(&self, alert: &Alert) -> Result<(), TransportError> {
        let body = Self::render_payload(alert);
        let resp = self
            .client
            .post(&self.webhook_url)
            .json(&body)
            .send()
            .await
            .map_err(|e| TransportError::Retryable(format!("slack send: {e}")))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let body = resp.text().await.unwrap_or_default();
        if status.as_u16() >= 500 || status.as_u16() == 429 {
            return Err(TransportError::Retryable(format!(
                "slack {status} {body}"
            )));
        }
        Err(TransportError::Permanent(format!("slack {status} {body}")))
    }
}
