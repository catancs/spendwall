use crate::counter::SpendWindowCounter;
use crate::evaluate::{evaluate, SpendRequest};
use crate::types::{Cap, PolicyError, PolicyState, SerializableCap, SerializableSnapshot};
use spendwall_core::{Action, CapId, PolicyDecision};
use std::collections::HashMap;
use tokio::sync::{mpsc, oneshot};

pub enum PolicyCommand {
    Evaluate {
        req: SpendRequest,
        reply: oneshot::Sender<PolicyDecision>,
    },
    ReplaceState {
        state: PolicyState,
        reply: oneshot::Sender<()>,
    },
    /// Replace only the synthetic per-key budget caps, leaving the file caps
    /// (from `caps.toml`) untouched. Lets the `AuthWatcher` push budget changes
    /// live without clobbering whatever the `CapsWatcher` last loaded.
    ReplaceBudgetCaps {
        caps: Vec<Cap>,
        reply: oneshot::Sender<()>,
    },
    KillSwitchGlobal {
        on: bool,
        reason: String,
        reply: oneshot::Sender<()>,
    },
    Reconcile {
        cap_id: CapId,
        key: crate::counter::EntryKey,
        actual_cents: i64,
    },
    /// Read-only projection of state + counters for MCP/panel callers.
    Snapshot {
        reply: oneshot::Sender<SerializableSnapshot>,
    },
}

#[derive(Clone)]
pub struct PolicyEngine {
    tx: mpsc::Sender<PolicyCommand>,
}

impl PolicyEngine {
    /// Constructs a `PolicyEngine` whose mailbox is already closed. Every
    /// `evaluate()` call returns `Err(PolicyError::MailboxClosed)`. This
    /// is intended for tests of fail-open / fail-closed behavior in the
    /// proxy and SDK API handlers — there is no production use for it.
    /// Lives here (rather than `#[cfg(test)]`) so cross-crate test code
    /// in `spendwall-proxy` and `spendwall-sdk-api` can import it.
    pub fn dead() -> Self {
        let (tx, _rx) = mpsc::channel::<PolicyCommand>(1);
        // Drop the receiver immediately; the channel is now closed and
        // every `tx.send().await` will fail with `SendError`, which
        // `evaluate()` maps to `PolicyError::MailboxClosed`.
        drop(_rx);
        Self { tx }
    }

    pub fn spawn(initial: PolicyState) -> Self {
        let (tx, mut rx) = mpsc::channel::<PolicyCommand>(256);
        tokio::spawn(async move {
            // Caps come from two independent sources kept as separate slices so
            // each watcher updates only its own: `file_caps` from caps.toml
            // (CapsWatcher) and `budget_caps`, the synthetic per-key budgets from
            // auth.toml (AuthWatcher). `merged` is the evaluated/snapshotted view,
            // rebuilt whenever either slice changes.
            let mut file_caps = initial.caps;
            let mut budget_caps: Vec<Cap> = Vec::new();
            let mut kill = initial.kill_switch_global;
            let mut merged = merge_caps(&file_caps, &budget_caps);
            let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    PolicyCommand::Evaluate { req, reply } => {
                        let d = if kill {
                            // CapId::parse always succeeds for "kill_switch" (alphanumeric + _),
                            // so unwrap is safe. Direct CapId(String) construction is not
                            // available across crates — the inner field is private.
                            PolicyDecision::blocked(
                                CapId::parse("kill_switch").unwrap(),
                                req.estimated_cost_cents,
                                0,
                            )
                        } else {
                            evaluate(&req, &merged, &mut counters)
                        };
                        let _ = reply.send(d);
                    }
                    PolicyCommand::ReplaceState { state: s, reply } => {
                        file_caps = s.caps;
                        kill = s.kill_switch_global;
                        merged = merge_caps(&file_caps, &budget_caps);
                        let _ = reply.send(());
                    }
                    PolicyCommand::ReplaceBudgetCaps { caps, reply } => {
                        budget_caps = caps;
                        merged = merge_caps(&file_caps, &budget_caps);
                        let _ = reply.send(());
                    }
                    PolicyCommand::KillSwitchGlobal { on, reason, reply } => {
                        kill = on;
                        tracing::info!("kill_switch_global={on} reason={reason}");
                        let _ = reply.send(());
                    }
                    PolicyCommand::Reconcile { cap_id, key, actual_cents } => {
                        if let Some(c) = counters.get_mut(&cap_id) {
                            c.reconcile(key, actual_cents);
                        }
                    }
                    PolicyCommand::Snapshot { reply } => {
                        // Single wall-clock read so every cap's window resolves
                        // against a consistent `now` (matches `evaluate`).
                        let now_utc = chrono::Utc::now();
                        let caps: Vec<SerializableCap> = merged
                            .iter()
                            .map(|cap| {
                                let used = counters
                                    .get_mut(&cap.id)
                                    .map(|c| c.sum_in_window(cap.window_len(now_utc)))
                                    .unwrap_or(0);
                                let remaining = cap.limit_cents.saturating_sub(used);
                                SerializableCap {
                                    id: cap.id.to_string(),
                                    period: format_period(cap.period.0),
                                    limit_cents: cap.limit_cents,
                                    used_cents: used,
                                    remaining_cents: remaining,
                                    action: action_to_str(cap.action).to_string(),
                                    reset: cap.reset.as_str().to_string(),
                                    secs_until_reset: cap.secs_until_reset(now_utc),
                                }
                            })
                            .collect();
                        let snapshot = SerializableSnapshot { caps, kill_switch_global: kill };
                        let _ = reply.send(snapshot);
                    }
                }
            }
        });
        Self { tx }
    }

    pub async fn evaluate(&self, req: SpendRequest) -> Result<PolicyDecision, PolicyError> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(PolicyCommand::Evaluate { req, reply }).await.map_err(|_| PolicyError::MailboxClosed)?;
        rx.await.map_err(|_| PolicyError::MailboxClosed)
    }

    pub async fn replace_state(&self, state: PolicyState) -> Result<(), PolicyError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(PolicyCommand::ReplaceState { state, reply })
            .await
            .map_err(|_| PolicyError::MailboxClosed)?;
        rx.await.map_err(|_| PolicyError::MailboxClosed)
    }

    /// Replace the synthetic per-key budget caps without disturbing the file
    /// caps. Called by the daemon's `AuthWatcher` on an `auth.toml` change.
    pub async fn replace_budget_caps(&self, caps: Vec<Cap>) -> Result<(), PolicyError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(PolicyCommand::ReplaceBudgetCaps { caps, reply })
            .await
            .map_err(|_| PolicyError::MailboxClosed)?;
        rx.await.map_err(|_| PolicyError::MailboxClosed)
    }

    pub async fn kill_switch_global(&self, on: bool, reason: String) -> Result<(), PolicyError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(PolicyCommand::KillSwitchGlobal { on, reason, reply })
            .await
            .map_err(|_| PolicyError::MailboxClosed)?;
        rx.await.map_err(|_| PolicyError::MailboxClosed)
    }

    /// Read-only projection of caps + running window totals. Used by the
    /// SDK API `/v1/policy/snapshot` route which backs the MCP
    /// `get_remaining_budget` tool.
    pub async fn snapshot(&self) -> Result<SerializableSnapshot, PolicyError> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(PolicyCommand::Snapshot { reply }).await.map_err(|_| PolicyError::MailboxClosed)?;
        rx.await.map_err(|_| PolicyError::MailboxClosed)
    }
}

/// The evaluated cap set: file caps (caps.toml) followed by synthetic per-key
/// budget caps (auth.toml). Order is stable so snapshot output stays predictable.
fn merge_caps(file: &[Cap], budget: &[Cap]) -> Vec<Cap> {
    let mut v = Vec::with_capacity(file.len() + budget.len());
    v.extend_from_slice(file);
    v.extend_from_slice(budget);
    v
}

fn action_to_str(a: Action) -> &'static str {
    match a {
        Action::Alert => "alert",
        Action::Block => "block",
        Action::RequireApproval => "require_approval",
    }
}

fn format_period(d: std::time::Duration) -> String {
    let secs = d.as_secs();
    if secs.is_multiple_of(86_400) && secs > 0 {
        format!("{}d", secs / 86_400)
    } else if secs.is_multiple_of(3600) && secs > 0 {
        format!("{}h", secs / 3600)
    } else if secs.is_multiple_of(60) && secs > 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}
