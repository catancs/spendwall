use crate::counter::SpendWindowCounter;
use crate::evaluate::{evaluate, SpendRequest};
use crate::types::{PolicyError, PolicyState};
use spendwall_core::{CapId, PolicyDecision};
use std::collections::HashMap;
use tokio::sync::{mpsc, oneshot};

pub enum PolicyCommand {
    Evaluate { req: SpendRequest, reply: oneshot::Sender<PolicyDecision> },
    ReplaceState { state: PolicyState, reply: oneshot::Sender<()> },
    KillSwitchGlobal { on: bool, reason: String, reply: oneshot::Sender<()> },
    Reconcile { cap_id: CapId, key: crate::counter::EntryKey, actual_cents: i64 },
}

#[derive(Clone)]
pub struct PolicyEngine {
    tx: mpsc::Sender<PolicyCommand>,
}

impl PolicyEngine {
    pub fn spawn(initial: PolicyState) -> Self {
        let (tx, mut rx) = mpsc::channel::<PolicyCommand>(256);
        tokio::spawn(async move {
            let mut state = initial;
            let mut counters: HashMap<CapId, SpendWindowCounter> = HashMap::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    PolicyCommand::Evaluate { req, reply } => {
                        let d = if state.kill_switch_global {
                            // CapId::parse always succeeds for "kill_switch" (alphanumeric + _),
                            // so unwrap is safe. Direct CapId(String) construction is not
                            // available across crates — the inner field is private.
                            PolicyDecision::blocked(
                                CapId::parse("kill_switch").unwrap(),
                                req.estimated_cost_cents,
                                0,
                            )
                        } else {
                            evaluate(&req, &state.caps, &mut counters)
                        };
                        let _ = reply.send(d);
                    }
                    PolicyCommand::ReplaceState { state: s, reply } => {
                        state = s;
                        let _ = reply.send(());
                    }
                    PolicyCommand::KillSwitchGlobal { on, reason, reply } => {
                        state.kill_switch_global = on;
                        tracing::info!("kill_switch_global={on} reason={reason}");
                        let _ = reply.send(());
                    }
                    PolicyCommand::Reconcile { cap_id, key, actual_cents } => {
                        if let Some(c) = counters.get_mut(&cap_id) {
                            c.reconcile(key, actual_cents);
                        }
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

    pub async fn kill_switch_global(&self, on: bool, reason: String) -> Result<(), PolicyError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(PolicyCommand::KillSwitchGlobal { on, reason, reply })
            .await
            .map_err(|_| PolicyError::MailboxClosed)?;
        rx.await.map_err(|_| PolicyError::MailboxClosed)
    }
}
