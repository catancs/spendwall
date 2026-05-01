use crate::migrations::run_migrations;
use crate::writer_tests as wt;
use crate::{open_pool, reconcile::update_actual_cost, AuditWriter};
use tempfile::tempdir;

#[tokio::test]
async fn reconcile_updates_actual_cost() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("r.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    let mut ev = wt::sample_event("a", 100);
    ev.spend.actual_cost_cents = None;
    let req_id = ev.spend.request_id.clone();
    h.send(ev);
    drop(h);
    w.await.unwrap();

    update_actual_cost(&pool, req_id.as_str(), 88).await.unwrap();

    let v: Option<i64> =
        sqlx::query_scalar("SELECT actual_cost_cents FROM spend_events WHERE request_id = ?")
            .bind(req_id.as_str())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(v, Some(88));
}

#[tokio::test]
async fn reconcile_idempotent_on_repeat() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("r.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let (w, h) = AuditWriter::spawn(pool.clone(), 64);
    let ev = wt::sample_event("a", 100);
    let req_id = ev.spend.request_id.clone();
    h.send(ev);
    drop(h);
    w.await.unwrap();

    update_actual_cost(&pool, req_id.as_str(), 50).await.unwrap();
    update_actual_cost(&pool, req_id.as_str(), 50).await.unwrap();
    let v: Option<i64> =
        sqlx::query_scalar("SELECT actual_cost_cents FROM spend_events WHERE request_id = ?")
            .bind(req_id.as_str())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(v, Some(50));
}
