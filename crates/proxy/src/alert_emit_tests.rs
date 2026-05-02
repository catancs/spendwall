//! Tests for `alert_emit::fire_alert` — verifies the spawn-detached
//! dispatcher path actually delivers to a configured `Transport`. Uses a
//! one-shot signal in the mock transport to know when delivery completed,
//! so the test deterministically waits without sleeping.

use crate::alert_emit::fire_alert;
use async_trait::async_trait;
use spendwall_alerts::{
    Alert, AlertDispatcher, AlertKind, DispatcherConfig, Severity, Transport, TransportError,
};
use std::sync::Arc;
use tokio::sync::Mutex;

/// Captures every delivered `Alert` and signals the first arrival via a
/// `oneshot` channel so the test can `.await` it without polling.
struct CapturingTransport {
    received: Arc<Mutex<Vec<Alert>>>,
    notify: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
}

#[async_trait]
impl Transport for CapturingTransport {
    fn name(&self) -> &'static str {
        "capturing"
    }
    async fn deliver(&self, alert: &Alert) -> Result<(), TransportError> {
        self.received.lock().await.push(alert.clone());
        if let Some(tx) = self.notify.lock().await.take() {
            // Receiver may already have dropped; the test path always holds it.
            let _ = tx.send(());
        }
        Ok(())
    }
}

#[tokio::test]
async fn fire_alert_delivers_to_transport_with_payload_extra_merged() {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();

    let received: Arc<Mutex<Vec<Alert>>> = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let notify: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = Arc::new(Mutex::new(Some(tx)));

    let transport: Arc<dyn Transport> =
        Arc::new(CapturingTransport { received: received.clone(), notify: notify.clone() });
    let dispatcher =
        Arc::new(AlertDispatcher::new(vec![transport], pool.clone(), DispatcherConfig::default()));

    fire_alert(
        dispatcher,
        AlertKind::CapBlocked,
        Severity::Critical,
        "agent-1".into(),
        "blocked: cap daily would project 200\u{a2} over 100\u{a2} limit".into(),
        serde_json::json!({
            "cap_id": "daily",
            "provider": "anthropic",
            "projected_cents": 200,
            "limit_cents": 100,
        }),
    );

    // Wait for first delivery (or fail fast if the spawn never runs).
    tokio::time::timeout(std::time::Duration::from_secs(2), rx)
        .await
        .expect("timed out waiting for fire_alert spawn to deliver")
        .expect("notify oneshot dropped before delivery");

    let alerts = received.lock().await;
    assert_eq!(alerts.len(), 1, "expected exactly one delivery");
    let a = &alerts[0];
    assert!(matches!(a.kind, AlertKind::CapBlocked));
    assert!(matches!(a.severity, Severity::Critical));
    assert_eq!(a.agent_id(), Some("agent-1"));
    assert!(a.payload.get("cap_id").and_then(|v| v.as_str()) == Some("daily"));
    assert_eq!(a.payload.get("provider").and_then(|v| v.as_str()), Some("anthropic"));
    assert_eq!(a.payload.get("projected_cents").and_then(|v| v.as_i64()), Some(200));
    assert_eq!(a.payload.get("limit_cents").and_then(|v| v.as_i64()), Some(100));
    assert!(a.message().unwrap_or("").contains("blocked"));
}

#[tokio::test]
async fn fire_alert_with_non_object_extra_falls_back_to_base_payload() {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();

    let received: Arc<Mutex<Vec<Alert>>> = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let notify: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = Arc::new(Mutex::new(Some(tx)));

    let transport: Arc<dyn Transport> =
        Arc::new(CapturingTransport { received: received.clone(), notify: notify.clone() });
    let dispatcher =
        Arc::new(AlertDispatcher::new(vec![transport], pool.clone(), DispatcherConfig::default()));

    // `extra` is a JSON null — non-object branch must not panic and must
    // still deliver the base payload (agent_id + message).
    fire_alert(
        dispatcher,
        AlertKind::CapAlert,
        Severity::Warning,
        "agent-2".into(),
        "approaching cap".into(),
        serde_json::Value::Null,
    );

    tokio::time::timeout(std::time::Duration::from_secs(2), rx)
        .await
        .expect("timed out waiting for delivery")
        .expect("notify dropped");

    let alerts = received.lock().await;
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].agent_id(), Some("agent-2"));
    assert_eq!(alerts[0].message(), Some("approaching cap"));
}

#[tokio::test]
async fn fire_alert_base_keys_win_against_extra_collisions() {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();

    let received: Arc<Mutex<Vec<Alert>>> = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let notify: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = Arc::new(Mutex::new(Some(tx)));

    let transport: Arc<dyn Transport> =
        Arc::new(CapturingTransport { received: received.clone(), notify: notify.clone() });
    let dispatcher =
        Arc::new(AlertDispatcher::new(vec![transport], pool.clone(), DispatcherConfig::default()));

    // Caller passes `agent_id` and `message` redundantly inside `extra`; the
    // base parameters are authoritative and must win the merge — pinning the
    // invariant the doc-comment promises.
    fire_alert(
        dispatcher,
        AlertKind::CapAlert,
        Severity::Warning,
        "real-agent".into(),
        "real-message".into(),
        serde_json::json!({
            "agent_id": "spoofed",
            "message": "spoofed",
            "cap_id": "daily",
        }),
    );

    tokio::time::timeout(std::time::Duration::from_secs(2), rx)
        .await
        .expect("timed out waiting for delivery")
        .expect("notify dropped");

    let alerts = received.lock().await;
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].agent_id(), Some("real-agent"));
    assert_eq!(alerts[0].message(), Some("real-message"));
    assert_eq!(alerts[0].payload.get("cap_id").and_then(|v| v.as_str()), Some("daily"));
}
