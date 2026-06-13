//! Cross-crate e2e for spend-anomaly detection: a per-agent daily-spend runaway
//! flows through the background tick (`spendwall_anomaly`), persists a detection
//! row, surfaces on the panel read path (`spendwall_audit::AuditQuery`), and
//! broadcasts a live `PanelEvent` (`spendwall_panel`). One deterministic flow
//! exercising every durable surface the feature promises operators.
//!
//! Deliberately omitted: the alert dispatch is `tokio::spawn`'d fire-and-forget
//! (timing-flaky), so it is not asserted here. The detection row + panel route
//! row + WS broadcast are the deterministic, durable evidence.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike, Duration as ChronoDuration, Timelike, Utc};

use spendwall_alerts::AlertDispatcher;
use spendwall_anomaly::tick::{run_tick, TickMemory};
use spendwall_anomaly::{AnomalyCfg, AnomalyDetector, Baseline};
use spendwall_audit::AuditQuery;
use spendwall_panel::{PanelEvent, PanelEventSender};

/// Day-of-week index Mon=0..Sun=6 (mirrors the tick's internal helper).
fn dow(ts: DateTime<Utc>) -> usize {
    ts.weekday().num_days_from_monday() as usize
}

/// Start-of-day (UTC) for a timestamp.
fn day_start(ts: DateTime<Utc>) -> DateTime<Utc> {
    ts.with_hour(0).unwrap().with_minute(0).unwrap().with_second(0).unwrap().with_nanosecond(0).unwrap()
}

/// Insert one successful spend_events row. Column list verified against
/// `crates/audit/migrations/20260430100000_initial.sql`; `outcome='success'`
/// so the tick's `WHERE outcome = 'success'` totals pick it up.
async fn seed_spend(pool: &sqlx::SqlitePool, agent: &str, ts: DateTime<Utc>, cents: i64) {
    let id = uuid::Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO spend_events
            (id, ts, agent_id, provider, model, source, input_tokens, output_tokens,
             estimated_cost_cents, actual_cost_cents, decision, binding_caps, tags,
             request_id, upstream_status, duration_ms, outcome, schema_version)
         VALUES (?, ?, ?, 'anthropic', 'm', 'proxy', 1, 1, ?, ?, 'allowed', '[]', '{}',
                 NULL, 200, 5, 'success', 1)",
    )
    .bind(id)
    .bind(ts.to_rfc3339())
    .bind(agent)
    .bind(cents)
    .bind(cents)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn daily_spend_runaway_persists_detection_and_broadcasts_panel_event() {
    // 1. A migrated pool and an ENABLED detector with low min_observations.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("anomaly_e2e.db");
    let pool = spendwall_audit::open_pool(&path).await.unwrap();
    spendwall_audit::run_migrations_helper(&pool).await.unwrap();

    let cfg = AnomalyCfg::from_parts(
        true,                      // enabled
        0.3,                       // ewma_alpha
        3.0,                       // sensitivity_k
        5,                         // min_observations (low, so the primed baseline warms up)
        Duration::from_secs(3600), // alert_cooldown
    );
    let detector = AnomalyDetector::new(cfg);

    // A fixed `now` (a Monday) makes the weekday bucket and assertions deterministic.
    let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z").unwrap().with_timezone(&Utc);

    // 2. Prime "agent-x"'s daily_spend baseline for `now`'s weekday with MILDLY
    //    VARYING values (mean ~100). A CONSTANT series has variance 0 and the
    //    detector's zero-variance guard would NEVER flag it — a real trap.
    let mut baseline = Baseline::default();
    for &day_total in &[90.0, 110.0, 95.0, 105.0, 100.0, 108.0, 92.0, 102.0] {
        baseline.update(day_total, 0.3);
    }
    detector.set_daily_baseline("agent-x", dow(day_start(now)), baseline);

    // ...and seed a runaway: ~5000¢ already spent today vs a ~100¢ baseline.
    seed_spend(&pool, "agent-x", day_start(now) + ChronoDuration::hours(2), 5000).await;

    // 3. Build a PanelEventSender and SUBSCRIBE before run_tick — the broadcast
    //    channel only delivers events sent after a receiver exists.
    let events = PanelEventSender::new();
    let mut rx = events.subscribe();

    // An AlertDispatcher with zero transports: dispatch is a no-op (not asserted).
    let alerts = Arc::new(AlertDispatcher::new(vec![], pool.clone(), Default::default()));
    let mut mem = TickMemory::default();

    // 4. One tick.
    let report = run_tick(&pool, &detector, &alerts, &events, &mut mem, now).await.unwrap();

    // 5. The tick reports exactly one detection (the 5000¢ runaway).
    assert_eq!(report.detections, 1, "the 5000¢ partial day should exceed the ~100¢ baseline ceiling");

    // 6. A daily_spend detection row was persisted.
    let n: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM anomaly_detections WHERE kind = 'daily_spend' AND agent_id = 'agent-x'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(n, 1, "exactly one daily_spend detection row for agent-x");

    // 7. The panel read path (the `/api/anomalies` query) returns it.
    let rows = AuditQuery::new(pool.clone()).list_recent_detections(50).await.unwrap();
    let hit = rows.iter().find(|r| r.agent_id == "agent-x" && r.kind == "daily_spend");
    let hit = hit.expect("panel feed surfaces the agent-x daily_spend detection");
    assert_eq!(hit.observed_cents, 5000, "the feed carries the observed runaway total");

    // 8. The subscribed receiver got a live AnomalyDetected event. Bounded so a
    //    regression that drops the broadcast fails fast rather than hanging.
    let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("AnomalyDetected event should broadcast within 2s")
        .expect("broadcast channel should not be closed");
    match ev {
        PanelEvent::AnomalyDetected { agent_id, kind, severity } => {
            assert_eq!(agent_id, "agent-x");
            assert_eq!(kind, "daily_spend");
            assert!(
                matches!(severity.as_str(), "warning" | "critical"),
                "daily-spend spike severity is warning or critical, got {severity:?}"
            );
        }
        other => panic!("expected PanelEvent::AnomalyDetected, got {other:?}"),
    }
}
