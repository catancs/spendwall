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
        600,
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
            600,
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
        create_and_wait(
            &pool2,
            &agent,
            "do thing",
            1000,
            None,
            "{}".into(),
            Duration::from_secs(5),
            600,
            &events2,
        )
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

// --- try_consume (T48) ----------------------------------------------------

use spendwall_audit::approvals::insert_pending;
use spendwall_core::{ScopeAxes, ScopePredicate};

async fn seed_grant(pool: &SqlitePool, id: &str, agent: &str, scope_json: &str, cents: i64) {
    let row = spendwall_audit::approvals::ApprovalRow {
        id: id.into(),
        created_at: Utc::now(),
        agent_id: agent.into(),
        requested_action: "task".into(),
        estimated_cost_cents: cents,
        justification: None,
        scope_predicate_json: scope_json.into(),
        ttl_seconds: 60,
        expires_at: Utc::now() + ChronoDuration::seconds(60),
        valid_for_seconds: 600,
    };
    insert_pending(pool, &row).await.unwrap();
    mark_resolved(pool, id, ResolveAction::Granted, None).await.unwrap();
}

fn axes(agent: &str, provider: &str, model: &str) -> ScopeAxes {
    ScopeAxes {
        agent_id: agent.into(),
        provider: provider.into(),
        model: model.into(),
        app: None,
        key_id: None,
        tags: Default::default(),
    }
}

#[tokio::test]
async fn try_consume_matches_scope_and_decrements() {
    let pool = test_pool().await;
    let events = PanelEventSender::new();
    let scope = serde_json::to_string(&ScopePredicate {
        agent_id: Some("a1".into()),
        provider: Some("anthropic".into()),
        model_glob: Some("claude-*".into()),
        app: None,
        key_id: None,
        tags: Default::default(),
    })
    .unwrap();
    seed_grant(&pool, "swa_s1", "a1", &scope, 1000).await;

    // Wrong provider → miss.
    let miss =
        try_consume(&pool, &events, &axes("a1", "openai", "gpt-4o"), 100, None, ConsumptionSource::SdkCheck)
            .await
            .unwrap();
    assert!(miss.is_none());

    // Match → draw 400, not exhausted.
    let mut rx = events.subscribe();
    let hit = try_consume(
        &pool,
        &events,
        &axes("a1", "anthropic", "claude-3-5-sonnet"),
        400,
        Some("req-1"),
        ConsumptionSource::Proxy,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(hit.approval_id, "swa_s1");
    assert_eq!(hit.remaining_cents, 600);
    assert!(!hit.exhausted);
    assert!(hit.consumption_id.starts_with("swc_"));
    match rx.recv().await.unwrap() {
        PanelEvent::ApprovalConsumed { approval_id, remaining_cents } => {
            assert_eq!(approval_id, "swa_s1");
            assert_eq!(remaining_cents, 600);
        }
        other => panic!("expected ApprovalConsumed, got {other:?}"),
    }
}

#[tokio::test]
async fn try_consume_drains_fifo_and_skips_too_small() {
    let pool = test_pool().await;
    let events = PanelEventSender::new();
    seed_grant(&pool, "swa_q1", "a1", "{}", 50).await; // too small for a 100¢ draw
    seed_grant(&pool, "swa_q2", "a1", "{}", 1000).await; // FIFO-second but only fit

    let hit =
        try_consume(&pool, &events, &axes("a1", "anthropic", "m"), 100, None, ConsumptionSource::SdkCheck)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(hit.approval_id, "swa_q2", "skips the under-budget grant");

    // Draw 50 → FIFO picks swa_q1 first.
    let hit2 =
        try_consume(&pool, &events, &axes("a1", "anthropic", "m"), 50, None, ConsumptionSource::SdkCheck)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(hit2.approval_id, "swa_q1");
    assert!(hit2.exhausted);
}

#[tokio::test]
async fn try_consume_concurrent_draws_cannot_overspend() {
    let pool = test_pool().await;
    let events = PanelEventSender::new();
    seed_grant(&pool, "swa_r1", "a1", "{}", 100).await; // budget covers exactly ONE 100¢ draw

    let mut wins = 0;
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let (p, e) = (pool.clone(), events.clone());
        tasks.push(tokio::spawn(async move {
            try_consume(&p, &e, &axes("a1", "anthropic", "m"), 100, None, ConsumptionSource::SdkCheck)
                .await
                .unwrap()
        }));
    }
    for t in tasks {
        if t.await.unwrap().is_some() {
            wins += 1;
        }
    }
    assert_eq!(wins, 1, "exactly one concurrent draw may win");
}

#[tokio::test]
async fn try_consume_skips_unparseable_predicate_fail_closed() {
    let pool = test_pool().await;
    let events = PanelEventSender::new();
    seed_grant(&pool, "swa_u1", "a1", "not json", 1000).await;
    let miss =
        try_consume(&pool, &events, &axes("a1", "anthropic", "m"), 10, None, ConsumptionSource::SdkCheck)
            .await
            .unwrap();
    assert!(miss.is_none(), "unreadable predicate must never match");
}

#[tokio::test]
async fn consume_inline_grant_drains_fully_and_links() {
    let pool = test_pool().await;
    let events = PanelEventSender::new();
    seed_grant(&pool, "swa_i1", "a1", "{}", 700).await;
    consume_inline_grant(&pool, &events, "swa_i1", "req-inline").await.unwrap();

    let row: (String, Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT status, remaining_cents, consumed_by_event_id FROM approvals WHERE id='swa_i1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.0, "consumed");
    assert_eq!(row.1, Some(0));
    assert_eq!(row.2.as_deref(), Some("req-inline"));
    let src: (String, i64) =
        sqlx::query_as("SELECT source, amount_cents FROM approval_consumptions WHERE approval_id='swa_i1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(src.0, "inline_hold");
    assert_eq!(src.1, 700);
}
