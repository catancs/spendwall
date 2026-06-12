use super::*;
use spendwall_audit::approvals::{list_pending, mark_resolved, ResolveAction};
use spendwall_audit::{migrations::run_migrations, open_pool};
use std::time::Duration;

async fn test_pool() -> SqlitePool {
    let dir = tempfile::tempdir().unwrap();
    let pool = open_pool(&dir.path().join("t.db")).await.unwrap();
    run_migrations(&pool).await.unwrap();
    // leak the tempdir so the file outlives this fn for the test's duration
    std::mem::forget(dir);
    pool
}

#[tokio::test]
async fn times_out_when_no_human_resolves() {
    let pool = test_pool().await;
    let events = PanelEventSender::new();
    let agent = AgentId::parse("test-agent").unwrap();
    let (id, outcome) = create_and_wait(
        &pool,
        &agent,
        "do thing",
        1000,
        None,
        "{}".into(),
        Duration::from_millis(300),
        &events,
    )
    .await
    .unwrap();
    assert!(id.starts_with("swa_"));
    assert_eq!(outcome, HoldOutcome::Timeout);
}

#[tokio::test]
async fn unblocks_granted_when_human_resolves() {
    let pool = test_pool().await;
    let events = PanelEventSender::new();

    let pool2 = pool.clone();
    let events2 = events.clone();
    let handle = tokio::spawn(async move {
        let agent = AgentId::parse("test-agent").unwrap();
        create_and_wait(
            &pool2,
            &agent,
            "do thing",
            1000,
            Some("because".into()),
            "{}".into(),
            Duration::from_secs(5),
            &events2,
        )
        .await
    });

    // Act as the human: find the pending row and grant it.
    loop {
        let pending = list_pending(&pool).await.unwrap();
        if let Some(row) = pending.first() {
            mark_resolved(&pool, &row.id, ResolveAction::Granted, None).await.unwrap();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (_id, outcome) = handle.await.unwrap().unwrap();
    assert_eq!(outcome, HoldOutcome::Granted);
}

#[tokio::test]
async fn unblocks_denied_when_human_resolves() {
    let pool = test_pool().await;
    let events = PanelEventSender::new();

    let pool2 = pool.clone();
    let events2 = events.clone();
    let handle = tokio::spawn(async move {
        let agent = AgentId::parse("test-agent").unwrap();
        create_and_wait(&pool2, &agent, "do thing", 1000, None, "{}".into(), Duration::from_secs(5), &events2)
            .await
    });

    loop {
        let pending = list_pending(&pool).await.unwrap();
        if let Some(row) = pending.first() {
            mark_resolved(&pool, &row.id, ResolveAction::Denied, None).await.unwrap();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (_id, outcome) = handle.await.unwrap().unwrap();
    assert_eq!(outcome, HoldOutcome::Denied);
}
