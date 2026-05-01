use crate::{open_pool, AuditQuery, AuditWriter};
use crate::migrations::run_migrations;
use crate::writer_tests as wt; // re-use sample_event helper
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
    drop(h); w.await.unwrap();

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
    h.send(wt::sample_event("big",   500));
    h.send(wt::sample_event("big",   200));
    h.send(wt::sample_event("mid",    50));
    drop(h); w.await.unwrap();

    let q = AuditQuery::new(pool);
    let rows = q.per_agent(Utc::now() - Duration::hours(1), 10).await.unwrap();
    assert_eq!(rows[0].agent_id, "big");
    assert_eq!(rows[0].cost_cents, 700);
    assert_eq!(rows[1].agent_id, "mid");
    assert_eq!(rows[2].agent_id, "small");
}
