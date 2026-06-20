use crate::counter::SpendWindowCounter;
use crate::types::Cap;
use spendwall_core::{crosses_approaching, Action, AgentId, CapId, PolicyDecision, ScopeAxes};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct SpendRequest {
    pub agent_id: AgentId,
    pub provider: String,
    pub model: String,
    pub tags: HashMap<String, String>,
    pub estimated_cost_cents: i64,
    /// App label resolved from the calling process's peer-creds at UDS
    /// accept (see `spendwall_core::PeerInfo::app_label`). `None` when
    /// the request didn't arrive over UDS or peer-cred resolution failed.
    /// Threaded into `ScopeAxes::app` so per-app caps can match.
    pub app: Option<String>,
    /// The `id` of the virtual key that authenticated the request, if any.
    /// `None` for an anonymous/legacy bearer or non-key paths (e.g. the proxy).
    /// Threaded into `ScopeAxes::key_id` so per-key caps (VK3) can match and the
    /// audit row attributes spend to the key.
    pub key_id: Option<String>,
}

impl SpendRequest {
    pub fn axes(&self) -> ScopeAxes {
        ScopeAxes {
            agent_id: self.agent_id.as_str().to_string(),
            provider: self.provider.clone(),
            model: self.model.clone(),
            app: self.app.clone(),
            key_id: self.key_id.clone(),
            tags: self.tags.clone(),
        }
    }
}

pub fn evaluate(
    req: &SpendRequest,
    caps: &[Cap],
    counters: &mut HashMap<CapId, SpendWindowCounter>,
) -> PolicyDecision {
    let scope = req.axes();
    // TODO(tier2-followup): a cap's `team_id` is ownership/visibility metadata
    // only — enforcement still matches purely on `scope`, NOT on team. Making
    // caps team-aware at enforcement time (e.g. "this cap only limits spend
    // attributed to its team") would require threading the request's resolved
    // team through `SpendRequest`/axes and filtering here, and a clear semantic
    // for an unteamed request vs a global (team_id=None) cap. Out of scope for the
    // ownership+visibility task; left deliberately unbuilt to avoid inventing
    // enforcement behavior.
    let matching: Vec<&Cap> = caps.iter().filter(|c| c.scope.matches(&scope)).collect();

    // One wall-clock read for the whole evaluation so every matching cap resolves
    // its window against a consistent `now`. For rolling caps `window_len` returns
    // `period` exactly (behavior unchanged); for calendar caps it returns
    // `now - boundary`, which the Instant-based counter consumes identically.
    let now_utc = chrono::Utc::now();

    let mut decision = PolicyDecision::default();
    for cap in &matching {
        let counter = counters.entry(cap.id.clone()).or_default();
        let used = counter.sum_in_window(cap.window_len(now_utc));
        let projected = used + req.estimated_cost_cents;
        // Approaching fires once per cap whenever this request *first crosses*
        // the 80% line (regardless of action). Computed against the
        // pre-increment `used` so a single request that takes a cap from
        // 70% → 95% still counts as a first crossing for this cap.
        let approaches = crosses_approaching(used, req.estimated_cost_cents, cap.limit_cents);
        if projected > cap.limit_cents {
            match cap.action {
                Action::Block => {
                    let mut blocked = PolicyDecision::blocked(cap.id.clone(), projected, cap.limit_cents)
                        .with_alert(cap.id.clone());
                    if approaches {
                        blocked = blocked.with_approaching(cap.id.clone());
                    }
                    return blocked;
                }
                Action::Alert => decision = decision.with_alert(cap.id.clone()),
                Action::RequireApproval => {
                    decision = decision.with_approval_required(cap.id.clone()).with_alert(cap.id.clone())
                }
            }
        }
        if approaches {
            decision = decision.with_approaching(cap.id.clone());
        }
    }

    // Optimistic increment; reconciled post-flight by the audit reconciliation task.
    for cap in &matching {
        counters.entry(cap.id.clone()).or_default().push(req.estimated_cost_cents);
    }

    decision
}
