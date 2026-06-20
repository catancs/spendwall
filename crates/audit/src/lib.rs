pub mod approvals;
pub mod metrics_record;
pub mod migrations;
pub mod otel_record;
pub mod pool;
pub mod query;
pub mod reconcile;
pub mod reconcile_anthropic;
pub mod reconcile_openai;
pub mod reconcile_stripe;
pub mod retention;
pub mod writer;

pub use metrics_record::record_event as record_metrics;
pub use migrations::run_migrations as run_migrations_helper;
pub use pool::{open_in_memory, open_pool, AuditPool};
pub use query::AuditQuery;
pub use query::PerAgentRow;
pub use query::TeamScope;
pub use reconcile::{reconcile_loop, FakeReconciler, ReconcileOutcome, Reconciler, UsageRecord};
pub use reconcile_anthropic::AnthropicReconciler;
pub use reconcile_openai::OpenAIReconciler;
pub use reconcile_stripe::{InvoiceFinalized, InvoiceLine, StripeReconciler};
pub use retention::{prune_anomaly_detections, prune_spend_events};
pub use writer::{AgentTeamResolver, AuditWriter, AuditWriterHandle};

// Re-exports needed for cross-crate audit ingress (sdk_api / proxy in plan 2).
pub use spendwall_core::{AuditEvent, Outcome, SpendEvent};

/// Public alias for the audit-writer mailbox sender. Cross-crate consumers
/// (e.g. `sdk_api::routes::SdkApiState`) hold `Arc<AuditEventTx>` and call
/// `try_send` to push events without blocking.
pub type AuditEventTx = tokio::sync::mpsc::Sender<spendwall_core::AuditEvent>;

#[cfg(test)]
mod approvals_tests;
#[cfg(test)]
mod migrations_tests;
#[cfg(test)]
mod pool_tests;
#[cfg(test)]
mod query_tests;
#[cfg(test)]
mod reconcile_stripe_tests;
#[cfg(test)]
mod reconcile_tests;
#[cfg(test)]
pub mod writer_tests;
