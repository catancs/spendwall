//! StripeReconciler — drains a channel of finalized-invoice events and
//! backfills `actual_cost_cents` on `spend_events` rows whose
//! `tags.stripe_invoice_line_id` matches a Stripe line item id.
//!
//! Unlike the Anthropic and OpenAI reconcilers, this one is not driven by a
//! polling HTTP endpoint. The `sdk_api::webhooks_stripe` handler verifies a
//! signed Stripe webhook (HMAC-SHA256), parses the typed event, and forwards
//! `InvoiceFinalized` payloads onto a `tokio::sync::mpsc::Sender`. The
//! receiver lives here, owned by the reconciler and drained on every tick of
//! the shared `reconcile_loop`.
//!
//! # Schema slot
//!
//! `spend_events.tags` is a JSON column (`TEXT NOT NULL DEFAULT '{}'`). When
//! a future Stripe billing-plan integration starts tagging proxy rows with
//! `{"stripe_invoice_line_id": "il_..."}`, this reconciler matches by that
//! key and rewrites the row's `actual_cost_cents`. For M1 the schema slot is
//! reserved — the proxy doesn't yet emit it — so most webhook events will
//! log "no matching spend_event row" and that is fine: it is the correct
//! degraded behavior until the billing-plan integration ships.

use crate::reconcile::{ReconcileOutcome, Reconciler};
use crate::AuditPool;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tokio::sync::mpsc::Receiver;
use tokio::sync::Mutex;
use tracing::warn;

/// Single line item inside a Stripe `invoice.finalized` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvoiceLine {
    /// Stripe's `il_...` line item id. Matched against
    /// `tags.stripe_invoice_line_id` on `spend_events`.
    pub line_id: String,
    /// Amount in the smallest currency unit (cents for USD). Stripe
    /// guarantees integer cents on every documented currency we care about.
    pub amount_cents: i64,
}

/// Parsed Stripe `invoice.finalized` event. Defined here (not in `sdk_api`)
/// so both the webhook parser and the reconciler share the same shape
/// without duplicating the type. `sdk_api` already depends on `audit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvoiceFinalized {
    pub invoice_id: String,
    pub lines: Vec<InvoiceLine>,
}

/// Channel-backed reconciler. The owning component (the daemon) constructs
/// the `(tx, rx)` pair, hands `tx` to `SdkApiState`, and wraps `rx` with
/// `StripeReconciler::new`. The reconciler is then registered with
/// `reconcile_loop` like any other provider.
///
/// The receiver sits behind a `Mutex` because `Reconciler::reconcile_window`
/// takes `&self`, but `mpsc::Receiver::try_recv` requires `&mut self`. The
/// loop only ever holds one outstanding call per provider, so contention is
/// effectively zero.
pub struct StripeReconciler {
    rx: Mutex<Receiver<InvoiceFinalized>>,
}

impl StripeReconciler {
    pub fn new(rx: Receiver<InvoiceFinalized>) -> Self {
        Self { rx: Mutex::new(rx) }
    }
}

#[async_trait]
impl Reconciler for StripeReconciler {
    fn name(&self) -> &'static str {
        "stripe"
    }

    async fn reconcile_window(
        &self,
        pool: &AuditPool,
        _since: DateTime<Utc>,
    ) -> Result<ReconcileOutcome, sqlx::Error> {
        let mut outcome = ReconcileOutcome::default();
        let mut rx = self.rx.lock().await;

        // Drain pending events without blocking. Each tick consumes
        // everything that's accumulated since the last tick; if the channel
        // is empty (or disconnected) try_recv returns Err and the drain ends.
        while let Ok(event) = rx.try_recv() {
            for line in event.lines {
                let updated = sqlx::query(
                    r#"UPDATE spend_events
                       SET actual_cost_cents = ?
                       WHERE json_extract(tags, '$.stripe_invoice_line_id') = ?"#,
                )
                .bind(line.amount_cents)
                .bind(&line.line_id)
                .execute(pool)
                .await?;

                if updated.rows_affected() > 0 {
                    outcome.rows_updated += updated.rows_affected();
                } else {
                    warn!(
                        provider = "stripe",
                        invoice_id = %event.invoice_id,
                        line_id = %line.line_id,
                        amount_cents = line.amount_cents,
                        "stripe line item has no matching spend_event row (schema slot reserved; expected pre-billing-plan)"
                    );
                }
            }
        }

        Ok(outcome)
    }
}
