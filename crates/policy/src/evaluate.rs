use crate::counter::SpendWindowCounter;
use crate::types::Cap;
use spendwall_core::scope::ScopeAxes;
use spendwall_core::{Action, AgentId, CapId, PolicyDecision};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct SpendRequest {
    pub agent_id:             AgentId,
    pub provider:             String,
    pub model:                String,
    pub tags:                 HashMap<String, String>,
    pub estimated_cost_cents: i64,
}

impl SpendRequest {
    pub fn axes(&self) -> ScopeAxes {
        ScopeAxes {
            agent_id: self.agent_id.as_str().to_string(),
            provider: self.provider.clone(),
            model:    self.model.clone(),
            tags:     self.tags.clone(),
        }
    }
}

pub fn evaluate(
    req:      &SpendRequest,
    caps:     &[Cap],
    counters: &mut HashMap<CapId, SpendWindowCounter>,
) -> PolicyDecision {
    let scope = req.axes();
    let matching: Vec<&Cap> = caps.iter().filter(|c| c.scope.matches(&scope)).collect();

    let mut decision = PolicyDecision::default();
    for cap in &matching {
        let counter = counters.entry(cap.id.clone()).or_default();
        let used = counter.sum_in_window(cap.period.0);
        let projected = used + req.estimated_cost_cents;
        if projected > cap.limit_cents {
            match cap.action {
                Action::Block => return PolicyDecision::blocked(cap.id.clone(), projected, cap.limit_cents)
                    .with_alert(cap.id.clone()),
                Action::Alert => decision = decision.with_alert(cap.id.clone()),
                Action::RequireApproval => decision = decision
                    .with_approval_required(cap.id.clone())
                    .with_alert(cap.id.clone()),
            }
        }
    }

    // Optimistic increment; reconciled post-flight by the audit reconciliation task.
    for cap in &matching {
        counters.entry(cap.id.clone()).or_default().push(req.estimated_cost_cents);
    }

    decision
}
