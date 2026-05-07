#![allow(non_snake_case)]
//! Tests for `StripeReconciler` — verifies that the reconciler drains the
//! webhook channel, applies matching invoice line items by
//! `tags.stripe_invoice_line_id`, leaves non-matching rows untouched, and
//! drains-then-stays-empty between ticks.

use crate::migrations::run_migrations;
use crate::pool::open_in_memory;
use crate::reconcile::Reconciler;
use crate::reconcile_stripe::{InvoiceFinalized, InvoiceLine, StripeReconciler};
use chrono::Utc;

async fn insert_event(
    pool: &sqlx::SqlitePool,
    request_id: &str,
    tags_json: &str,
    estimated_cents: i64,
    actual_cents: Option<i64>,
) {
    sqlx::query(
        r#"INSERT INTO spend_events
            (id, request_id, ts, agent_id, provider, model, source, input_tokens, output_tokens,
             estimated_cost_cents, actual_cost_cents, tags, decision, binding_caps,
             upstream_status, duration_ms, outcome)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
    )
    .bind(request_id)
    .bind(request_id)
    .bind(Utc::now().to_rfc3339())
    .bind("agent-x")
    .bind("anthropic")
    .bind("claude-3-5-sonnet-20241022")
    .bind("proxy")
    .bind(100i64)
    .bind(50i64)
    .bind(estimated_cents)
    .bind(actual_cents)
    .bind(tags_json)
    .bind("allowed")
    .bind("[]")
    .bind(200i64)
    .bind(120i64)
    .bind("success")
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn stripe_reconciler__updates_only_rows_with_matching_invoice_line_id() {
    let pool = open_in_memory().await.unwrap();
    run_migrations(&pool).await.unwrap();

    insert_event(&pool, "req-match", r#"{"stripe_invoice_line_id":"il_match"}"#, 100, None).await;
    insert_event(&pool, "req-other", "{}", 100, None).await;

    let (tx, rx) = tokio::sync::mpsc::channel::<InvoiceFinalized>(8);
    let reconciler = StripeReconciler::new(rx);

    tx.send(InvoiceFinalized {
        invoice_id: "in_1".into(),
        lines: vec![
            InvoiceLine { line_id: "il_match".into(), amount_cents: 12345 },
            InvoiceLine { line_id: "il_orphan".into(), amount_cents: 999 },
        ],
    })
    .await
    .unwrap();

    let outcome = reconciler.reconcile_window(&pool, Utc::now() - chrono::Duration::hours(1)).await.unwrap();
    assert_eq!(outcome.rows_updated, 1, "only the row tagged il_match should be updated");

    let updated: Option<i64> =
        sqlx::query_scalar("SELECT actual_cost_cents FROM spend_events WHERE request_id = 'req-match'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(updated, Some(12345));

    let untouched: Option<i64> =
        sqlx::query_scalar("SELECT actual_cost_cents FROM spend_events WHERE request_id = 'req-other'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(untouched, None, "rows without the tag must remain unchanged");
}

#[tokio::test]
async fn stripe_reconciler__second_tick_returns_zero_when_channel_drained() {
    let pool = open_in_memory().await.unwrap();
    run_migrations(&pool).await.unwrap();

    insert_event(&pool, "req-match", r#"{"stripe_invoice_line_id":"il_match"}"#, 100, None).await;

    let (tx, rx) = tokio::sync::mpsc::channel::<InvoiceFinalized>(8);
    let reconciler = StripeReconciler::new(rx);

    tx.send(InvoiceFinalized {
        invoice_id: "in_1".into(),
        lines: vec![InvoiceLine { line_id: "il_match".into(), amount_cents: 7777 }],
    })
    .await
    .unwrap();

    // First tick consumes the event.
    let first = reconciler.reconcile_window(&pool, Utc::now() - chrono::Duration::hours(1)).await.unwrap();
    assert_eq!(first.rows_updated, 1);

    // Second tick: channel is empty (but tx still alive), so try_recv yields
    // Empty and the drain loop exits with no work done.
    let second = reconciler.reconcile_window(&pool, Utc::now() - chrono::Duration::hours(1)).await.unwrap();
    assert_eq!(second.rows_updated, 0);
    assert_eq!(second.drift_alerts, 0);
}
