use crate::migrations::run_migrations;
use crate::writer_tests as wt; // re-use sample_event helper
use crate::{open_pool, AuditQuery, AuditWriter};
use chrono::{Duration, Utc};
use tempfile::tempdir;

#[tokio::test]
async fn period_total_sums_actual_cost_for_success() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    h.send(wt::sample_event("a1", 50));
    h.send(wt::sample_event("a1", 25));
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool.clone());
    let since = Utc::now() - Duration::hours(1);
    let total = q.period_total(since).await.unwrap();
    assert_eq!(total, 75);
}

#[tokio::test]
async fn per_agent_breakdown_returns_top_n_descending() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    h.send(wt::sample_event("small", 10));
    h.send(wt::sample_event("big", 500));
    h.send(wt::sample_event("big", 200));
    h.send(wt::sample_event("mid", 50));
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows = q.per_agent(Utc::now() - Duration::hours(1), 10).await.unwrap();
    assert_eq!(rows[0].agent_id, "big");
    assert_eq!(rows[0].cost_cents, 700);
    assert_eq!(rows[1].agent_id, "mid");
    assert_eq!(rows[2].agent_id, "small");
}

#[tokio::test]
async fn recent_non_allowed_returns_blocked_only() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    let mut blocked = wt::sample_event("a", 10);
    blocked.decision_str = "blocked".into();
    blocked.outcome = spendwall_core::Outcome::CapBlocked;
    h.send(blocked);
    h.send(wt::sample_event("a", 5)); // allowed
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows = q.recent_non_allowed(chrono::Utc::now() - Duration::hours(1), 100).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].decision, "blocked");
}

#[tokio::test]
async fn list_recent_detections_newest_first() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();

    let t1 = "2026-06-13T10:00:00Z";
    let t2 = "2026-06-13T11:00:00Z";
    for (id, ts) in [("d1", t1), ("d2", t2)] {
        sqlx::query(
            "INSERT INTO anomaly_detections
                (id, ts, agent_id, kind, severity, observed_cents,
                 baseline_mean_cents, z_score, message)
             VALUES (?, ?, 'a1', 'event_cost', 'warning', 500, 100, 4.2, 'spike')",
        )
        .bind(id)
        .bind(ts)
        .execute(&pool)
        .await
        .unwrap();
    }

    let q = AuditQuery::new(pool);
    let rows = q.list_recent_detections(10).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].ts, t2); // newest first
    assert_eq!(rows[1].ts, t1);
}

#[tokio::test]
async fn tag_filter_finds_matching_customer() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    let mut acme = wt::sample_event("a", 10);
    acme.spend.tags.insert("customer_id".into(), "acme".into());
    h.send(acme);
    let mut other = wt::sample_event("a", 10);
    other.spend.tags.insert("customer_id".into(), "other".into());
    h.send(other);
    drop(h);
    w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows =
        q.tag_filter("customer_id", "acme", chrono::Utc::now() - Duration::hours(1), 100).await.unwrap();
    assert_eq!(rows.len(), 1);
}
