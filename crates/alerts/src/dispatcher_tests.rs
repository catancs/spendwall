//! Tests for `AlertDispatcher` and the `backoff_delay` math.

use crate::dispatcher::{backoff_delay, DispatcherConfig};
use crate::{Alert, AlertDispatcher, AlertKind, Severity, Transport, TransportError};
use async_trait::async_trait;
use serde_json::json;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn backoff_grows_exponentially_capped_at_max() {
    let cfg =
        DispatcherConfig { max_attempts: 8, base: Duration::from_millis(100), max: Duration::from_secs(8) };
    assert_eq!(backoff_delay(0, &cfg), Duration::from_millis(100));
    assert_eq!(backoff_delay(1, &cfg), Duration::from_millis(200));
    assert_eq!(backoff_delay(2, &cfg), Duration::from_millis(400));
    assert_eq!(backoff_delay(3, &cfg), Duration::from_millis(800));
    assert_eq!(backoff_delay(4, &cfg), Duration::from_millis(1600));
    assert_eq!(backoff_delay(5, &cfg), Duration::from_millis(3200));
    assert_eq!(backoff_delay(6, &cfg), Duration::from_millis(6400));
    // capped at 8s
    assert_eq!(backoff_delay(7, &cfg), Duration::from_secs(8));
    assert_eq!(backoff_delay(99, &cfg), Duration::from_secs(8));
}

struct AlwaysFailTransport {
    calls: Arc<AtomicU32>,
}

#[async_trait]
impl Transport for AlwaysFailTransport {
    fn name(&self) -> &'static str {
        "always_fail"
    }
    async fn deliver(&self, _alert: &Alert) -> Result<(), TransportError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(TransportError::Retryable("synthetic 503".into()))
    }
}

#[tokio::test]
async fn exhausted_retries_land_in_dlq_with_correct_attempts_count() {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();

    let calls = Arc::new(AtomicU32::new(0));
    let t: Arc<dyn Transport> = Arc::new(AlwaysFailTransport { calls: calls.clone() });
    let cfg =
        DispatcherConfig { max_attempts: 3, base: Duration::from_millis(1), max: Duration::from_millis(10) };
    let d = AlertDispatcher::new(vec![t], pool.clone(), cfg);

    let a = Alert {
        ts: chrono::Utc::now(),
        kind: AlertKind::CapBlocked,
        severity: Severity::Critical,
        payload: json!({ "agent_id": "a1", "message": "boom" }),
    };
    d.dispatch(&a).await;

    assert_eq!(calls.load(Ordering::SeqCst), 3, "exactly max_attempts deliveries");

    let row: (String, i64, String) = sqlx::query_as(
        "SELECT transport, attempts, last_error FROM alert_deadletter ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.0, "always_fail");
    assert_eq!(row.1, 3);
    assert!(row.2.contains("synthetic 503"), "got {}", row.2);
}

struct AlwaysPermanentTransport {
    calls: Arc<AtomicU32>,
}

#[async_trait]
impl Transport for AlwaysPermanentTransport {
    fn name(&self) -> &'static str {
        "always_permanent"
    }
    async fn deliver(&self, _alert: &Alert) -> Result<(), TransportError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(TransportError::Permanent("synthetic 404".into()))
    }
}

#[tokio::test]
async fn permanent_error_records_actual_attempt_count_in_dlq() {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();

    let calls = Arc::new(AtomicU32::new(0));
    let t: Arc<dyn Transport> = Arc::new(AlwaysPermanentTransport { calls: calls.clone() });
    let cfg =
        DispatcherConfig { max_attempts: 3, base: Duration::from_millis(1), max: Duration::from_millis(10) };
    let d = AlertDispatcher::new(vec![t], pool.clone(), cfg);

    let a = Alert {
        ts: chrono::Utc::now(),
        kind: AlertKind::CapBlocked,
        severity: Severity::Critical,
        payload: json!({ "agent_id": "a1", "message": "boom" }),
    };
    d.dispatch(&a).await;

    assert_eq!(calls.load(Ordering::SeqCst), 1, "permanent errors stop after first attempt");

    let row: (String, i64, String) = sqlx::query_as(
        "SELECT transport, attempts, last_error FROM alert_deadletter ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.0, "always_permanent");
    assert_eq!(row.1, 1, "DLQ should record 1 attempt for permanent error");
    assert!(row.2.contains("synthetic 404"), "got {}", row.2);
}
