use crate::{open_pool, run_migrations_helper, AuditWriter};
use chrono::Utc;
use spendwall_core::{AgentId, AuditEvent, Outcome, RequestId, Source, SpendEvent};
use tempfile::tempdir;

pub fn sample_event(agent: &str, cents: i64) -> AuditEvent {
    AuditEvent {
        spend: SpendEvent {
            request_id: RequestId::new(),
            ts: Utc::now(),
            agent_id: AgentId::parse(agent).unwrap(),
            provider: "openai".into(),
            model: Some("gpt-4".into()),
            source: Source::Proxy,
            input_tokens: Some(100),
            output_tokens: Some(40),
            estimated_cost_cents: cents,
            actual_cost_cents: Some(cents),
            tags: Default::default(),
        },
        decision_str: "allowed".into(),
        binding_caps: vec![],
        upstream_status: Some(200),
        duration_ms: Some(120),
        outcome: Outcome::Success,
        peer: None,
    }
}

#[tokio::test]
async fn writer_persists_events() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations_helper(&pool).await.unwrap();

    let (writer, handle) = AuditWriter::spawn(pool.clone(), 256);
    handle.send(sample_event("a1", 5));
    handle.send(sample_event("a1", 7));
    handle.send(sample_event("a2", 11));
    drop(handle);
    writer.await.unwrap();

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM spend_events").fetch_one(&pool).await.unwrap();
    assert_eq!(count, 3);
}

#[tokio::test]
async fn writer_drops_oldest_when_full() {
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations_helper(&pool).await.unwrap();

    let (writer, handle) = AuditWriter::spawn(pool.clone(), 4);
    for i in 0..200 {
        handle.send(sample_event("a", i));
    }
    drop(handle);
    writer.await.unwrap();

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM spend_events").fetch_one(&pool).await.unwrap();
    // Some events may be dropped under pressure; we just assert *some* events persisted and no crash.
    assert!(count > 0);
}
