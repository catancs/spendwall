use crate::{open_pool, run_migrations_helper, AuditWriter};
use chrono::Utc;
use spendwall_core::{
    AgentId, AuditEvent, Outcome, PeerInfo, RedactionConfig, RedactionMode, RequestId, Source, SpendEvent,
};
use std::sync::Arc;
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
            ttft_ms: Some(50),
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

#[tokio::test]
async fn writer_persists_peer_info_columns() {
    // Verify peer_pid / peer_uid / peer_exe / peer_app round-trip through
    // the writer and the new per-app query rolls them up correctly.
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations_helper(&pool).await.unwrap();

    let mut ev = sample_event("a1", 100);
    ev.peer = Some(PeerInfo {
        pid: 4242,
        uid: 501,
        exe_path: Some("/Applications/Cursor.app/Contents/MacOS/Cursor".into()),
        app_label: Some("Cursor".into()),
    });
    let mut anon_ev = sample_event("a2", 50);
    anon_ev.peer = None; // proxy/non-UDS path
    let mut other_app = sample_event("a3", 75);
    other_app.peer =
        Some(PeerInfo { pid: 9999, uid: 501, exe_path: None, app_label: Some("VS Code".into()) });

    let (writer, handle) = AuditWriter::spawn(pool.clone(), 256);
    handle.send(ev);
    handle.send(anon_ev);
    handle.send(other_app);
    drop(handle);
    writer.await.unwrap();

    // Spot-check a labelled row has its peer columns set.
    let row: (Option<i64>, Option<i64>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT peer_pid, peer_uid, peer_exe, peer_app FROM spend_events
             WHERE peer_app = 'Cursor'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.0, Some(4242));
    assert_eq!(row.1, Some(501));
    assert_eq!(row.2.as_deref(), Some("/Applications/Cursor.app/Contents/MacOS/Cursor"));
    assert_eq!(row.3.as_deref(), Some("Cursor"));

    // per_app query: 3 buckets (Cursor, VS Code, anonymous), summed.
    let q = crate::query::AuditQuery::new(pool.clone());
    let since = Utc::now() - chrono::Duration::seconds(60);
    let by_app = q.per_app(since, 100).await.unwrap();
    let map: std::collections::HashMap<&str, i64> =
        by_app.iter().map(|r| (r.app.as_str(), r.cost_cents)).collect();
    assert_eq!(map.get("Cursor"), Some(&100));
    assert_eq!(map.get("VS Code"), Some(&75));
    assert_eq!(map.get("(anonymous)"), Some(&50));
}

#[tokio::test]
async fn writer_applies_redaction_before_persisting_tags() {
    // Mask mode: the configured tag key should land on disk as
    // "[redacted]" while non-listed keys round-trip unchanged.
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations_helper(&pool).await.unwrap();

    let redaction =
        Arc::new(RedactionConfig { mode: RedactionMode::Mask, tag_keys: vec!["customer_id".into()] });

    let mut ev = sample_event("a1", 100);
    ev.spend.tags.insert("customer_id".into(), "acme-corp".into());
    ev.spend.tags.insert("feature".into(), "summarize".into());

    let (writer, handle) = AuditWriter::spawn_with_redaction(pool.clone(), 256, redaction);
    handle.send(ev);
    drop(handle);
    writer.await.unwrap();

    let tags_json: String =
        sqlx::query_scalar("SELECT tags FROM spend_events LIMIT 1").fetch_one(&pool).await.unwrap();
    let tags: std::collections::HashMap<String, String> = serde_json::from_str(&tags_json).unwrap();
    assert_eq!(tags.get("customer_id").map(String::as_str), Some("[redacted]"));
    assert_eq!(tags.get("feature").map(String::as_str), Some("summarize"));
}

#[tokio::test]
async fn writer_redaction_off_is_no_op() {
    // Default config (mode=Off): nothing is touched even when keys list
    // names a present tag. Backwards-compatible default.
    let dir = tempdir().unwrap();
    let pool = open_pool(&dir.path().join("a.db")).await.unwrap();
    run_migrations_helper(&pool).await.unwrap();

    let redaction = Arc::new(RedactionConfig::default()); // Mode::Off
    let mut ev = sample_event("a1", 100);
    ev.spend.tags.insert("customer_id".into(), "acme-corp".into());

    let (writer, handle) = AuditWriter::spawn_with_redaction(pool.clone(), 256, redaction);
    handle.send(ev);
    drop(handle);
    writer.await.unwrap();

    let tags_json: String =
        sqlx::query_scalar("SELECT tags FROM spend_events LIMIT 1").fetch_one(&pool).await.unwrap();
    assert!(tags_json.contains("acme-corp"), "default config should not redact, got {tags_json}");
}
