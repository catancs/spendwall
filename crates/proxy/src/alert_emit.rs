//! Spawn-detached alert emission helper.
//!
//! Policy decisions in the proxy hot-path can produce alerts (cap blocked,
//! approval requested, approaching cap). Alert delivery does network I/O
//! (Slack POST, SMTP send) with retries — awaiting it inline would add
//! seconds of latency to every observed decision. Instead, we
//! `tokio::spawn` the dispatch and detach: alert delivery is best-effort
//! and runs alongside the response path. Failed deliveries land in the
//! `alert_deadletter` table for human triage (see `spendwall-alerts`).

use spendwall_alerts::{Alert, AlertDispatcher, AlertKind, Severity};
use std::sync::Arc;

/// Build an `Alert` from primitive context and spawn-dispatch it. The
/// `extra` value is merged into the payload object alongside the
/// always-present `agent_id` and `message` keys; non-object `extra` is
/// silently ignored to keep the payload shape stable.
pub(crate) fn fire_alert(
    alerts: Arc<AlertDispatcher>,
    kind: AlertKind,
    severity: Severity,
    agent_id: String,
    message: String,
    extra: serde_json::Value,
) {
    let mut payload = serde_json::json!({ "agent_id": agent_id, "message": message });
    if let serde_json::Value::Object(extra_map) = extra {
        if let serde_json::Value::Object(payload_map) = &mut payload {
            for (k, v) in extra_map {
                payload_map.entry(k).or_insert(v);
            }
        }
    }
    let alert = Alert { ts: chrono::Utc::now(), kind, severity, payload };
    tokio::spawn(async move {
        alerts.dispatch(&alert).await;
    });
}
